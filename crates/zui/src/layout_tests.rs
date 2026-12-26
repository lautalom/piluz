//! Layout at small windows: the Conversation header at 941x508 and 1024x680, the login card and
//! the full emoji picker at 941x508, and the whole window at 461x508, a tiled third of a screen.

use rune::{A11yAuditOptions, ElementInfo, Env, Key, KeyEvent, Runtime, TextEdit, row, text};
use zmodel::{
    ActiveView, ChannelId, ConnectionState, CustomEmoji, DraftText, EditMessageState, MessageId,
    UiAction,
};

use crate::a11y_tests::UPDATE_INSTALLS;
use crate::all_org_search_tests::{noted_views, searched_view};
use crate::composer::EMOJI_PICKER_MIN_HEIGHT;
use crate::tests::{frames, tap};
use crate::{
    EMOJI_PICKER_LIMIT, EmojiPickerTarget, PiluzViewState, SignInPrompt, SignInReason,
    SsoMethodItem, UpdateInstall, UpdateNotice, demo_daily_driver_app_state, supported_locales,
};

pub(crate) const SHORT: (f32, f32) = (941.0, 508.0);
const NARROW: (f32, f32) = (1024.0, 680.0);
pub(crate) const TILED: (f32, f32) = (461.0, 508.0);

pub(crate) fn sized(state: PiluzViewState, size: (f32, f32)) -> Runtime<PiluzViewState> {
    let mut rt = Runtime::new(state, crate::view, size, Env::new(true, 1.0));
    settle(&mut rt);
    rt
}

pub(crate) fn settle(rt: &mut Runtime<PiluzViewState>) {
    for _ in 0..6 {
        rt.settle_all();
        frames(rt, 1);
    }
}

pub(crate) fn element(rt: &Runtime<PiluzViewState>, suffix: &str) -> ElementInfo {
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
                "conversation-header/toggle-topic-mute",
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

#[test]
fn the_search_placeholder_fits_in_every_locale() {
    for locale in supported_locales() {
        let mut v = busy_header(locale);
        v.search = TextEdit::default();
        let placeholder = crate::i18n::t!(v.tr(), "search.placeholder");
        let field = element(&sized(v, SHORT), "search/search-input").rect;
        let mut natural = Runtime::new(
            placeholder,
            |s: &&'static str, _: &mut rune::Cx<&'static str>| {
                row().child(text(*s).key("placeholder").font(crate::theme::BODY))
            },
            SHORT,
            Env::new(true, 1.0),
        );
        natural.frame(1.0 / 60.0);
        let width = natural
            .elements()
            .into_iter()
            .find(|e| e.path.ends_with("placeholder"))
            .map_or(0.0, |e| e.rect[2]);
        assert!(
            width > 0.0 && width <= field[2] - 16.0,
            "{locale}: {width} in {field:?}"
        );
    }
}

pub(crate) fn type_text(rt: &mut Runtime<PiluzViewState>, s: &str) {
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

/// Whether `inner` lies within `outer`, to half a point.
pub(crate) fn within([x, y, w, h]: [f32; 4], [ox, oy, ow, oh]: [f32; 4]) -> bool {
    x >= ox - 0.5 && y >= oy - 0.5 && x + w <= ox + ow + 0.5 && y + h <= oy + oh + 0.5
}

fn overlap([ax, ay, aw, ah]: [f32; 4], [bx, by, bw, bh]: [f32; 4]) -> bool {
    ax + 0.5 < bx + bw && bx + 0.5 < ax + aw && ay + 0.5 < by + bh && by + 0.5 < ay + ah
}

/// Fails unless every element is inside `area` and none covers another.
pub(crate) fn assert_apart(
    rt: &Runtime<PiluzViewState>,
    what: &str,
    area: [f32; 4],
    keys: &[&str],
) {
    let rects: Vec<(&str, [f32; 4])> = keys.iter().map(|k| (*k, element(rt, k).rect)).collect();
    for (i, (key, rect)) in rects.iter().enumerate() {
        assert!(
            within(*rect, area),
            "{what}: {key} {rect:?} leaves {area:?}"
        );
        for (other, r) in &rects[..i] {
            assert!(
                !overlap(*rect, *r),
                "{what}: {key} {rect:?} covers {other} {r:?}"
            );
        }
    }
}

pub(crate) fn assert_audit_clean(rt: &Runtime<PiluzViewState>, what: &str) {
    let issues = rt.a11y_audit_with(&A11yAuditOptions::all());
    assert!(issues.is_empty(), "{what}: {issues:?}");
}

#[test]
fn a_full_emoji_picker_scrolls_inside_its_box() {
    let mut app = demo_daily_driver_app_state();
    app.accounts[0].set_custom_emoji(
        (0..120)
            .map(|i| CustomEmoji {
                id: i.to_string(),
                name: format!("custom_emoji_number_{i}"),
                source_url: format!("/user_avatars/2/emoji/images/{i}.png"),
                deactivated: false,
            })
            .collect(),
    );
    let mut v = PiluzViewState::from_app_state(&app);
    v.open_emoji_picker(EmojiPickerTarget::Composer);
    let mut rt = sized(v, SHORT);
    let picker = element(&rt, "emoji-picker").rect;
    let search = element(&rt, "emoji-search").rect;
    let scroll = element(&rt, "emoji-scroll").rect;
    println!("picker {picker:?}, search {search:?}, scroll {scroll:?}");
    assert!(search[3] >= 29.5, "search {search:?}");
    assert!(picker[3] <= 260.5, "picker {picker:?}");
    assert!(scroll[3] >= 150.0, "scroll {scroll:?}");
    assert_apart(
        &rt,
        "picker",
        picker,
        &["emoji-header", "emoji-search", "emoji-scroll"],
    );
    let window = [0.0, 0.0, SHORT.0, SHORT.1];
    assert_apart(
        &rt,
        "window",
        window,
        &[
            "emoji-picker",
            "composer/body",
            "controls/attach",
            "controls/emoji",
            "controls/send",
        ],
    );
    assert_audit_clean(&rt, "emoji picker");

    let last = format!("emoji-grid/emoji-{}", EMOJI_PICKER_LIMIT - 1);
    assert!(!within(element(&rt, &last).rect, scroll));
    let (x, y) = (scroll[0] + scroll[2] / 2.0, scroll[1] + scroll[3] / 2.0);
    rt.pointer_move(x, y);
    for _ in 0..20 {
        rt.wheel(x, y, -120.0);
        frames(&mut rt, 2);
    }
    assert!(within(element(&rt, &last).rect, scroll));
    assert_eq!(element(&rt, "emoji-search").rect, search);
    tap(&mut rt, &last);
    assert!(rt.state.emoji_picker.is_none(), "the last emoji is picked");

    // A search with one result does not leave an empty box behind.
    rt.update(|s, _tx| {
        s.open_emoji_picker(EmojiPickerTarget::Composer);
        if let Some(picker) = &mut s.emoji_picker {
            picker.search.replace_text("rocket");
        }
    });
    settle(&mut rt);
    let picker = element(&rt, "emoji-picker").rect;
    assert!((100.0..=130.0).contains(&picker[3]), "{picker:?}");
}

/// A Conversation with a file picker error and an uploaded file's link in the composer.
fn tiled(locale: &str) -> PiluzViewState {
    let mut v = busy_header(locale);
    let unavailable = crate::i18n::t!(v.tr(), "composer.attach_unavailable");
    v.composer.attach_error = Some(unavailable.to_owned());
    v.composer.body = TextEdit::new(format!(
        "[piluz-upload-test.png](/user_uploads/26/{}/piluz-upload-test.png)",
        "p_A9-4oFn1JnAxRkInjuJS".repeat(4)
    ));
    v
}

#[test]
fn everything_fits_in_a_tiled_window_in_every_locale() {
    let window = [0.0, 0.0, TILED.0, TILED.1];
    for locale in supported_locales() {
        let rt = sized(tiled(locale), TILED);
        assert!(rt.find("panes/sidebar").is_none(), "{locale}");
        assert_apart(
            &rt,
            locale,
            window,
            &[
                "org-rail",
                "conversation-header/controls/heading",
                "conversation-header/controls/mark-read",
                "conversation-header/controls/toggle-topic-mute",
                "auto-mark-read",
                "search/search-input",
                "search-clear",
                "attach-error/text",
                "attach-error/dismiss",
                "composer/body",
                "controls/attach",
                "controls/emoji",
                "controls/hint",
                "controls/send",
                "status-bar",
            ],
        );
        let banner = element(&rt, "attach-error").rect;
        assert_apart(
            &rt,
            locale,
            banner,
            &["attach-error/text", "attach-error/dismiss"],
        );
        // Every message row, too.
        for e in rt.elements() {
            let [x, _, w, _] = e.rect;
            if !e.exiting && e.path.contains("message-rows/") && e.path.contains("/meta") {
                assert!(
                    x >= -0.5 && x + w <= TILED.0 + 0.5,
                    "{locale}: {} {:?}",
                    e.path,
                    e.rect
                );
            }
        }
        assert_audit_clean(&rt, locale);
        if *locale == "en" {
            for key in [
                "attach-error/text",
                "attach-error/dismiss",
                "composer/body",
                "controls/attach",
                "controls/emoji",
                "controls/send",
                "conversation",
            ] {
                println!("{key} {:?}", element(&rt, key).rect);
            }
        }
        reconnecting_feed_fits(locale);
    }
}

/// [`tiled`] with messages and Topics that did not load, a sign-in the server refused, and a
/// message list that paging back detached from the newest messages.
fn tiled_with_failures(locale: &str) -> PiluzViewState {
    let mut app = demo_daily_driver_app_state();
    let acct = &mut app.accounts[0];
    acct.connection = ConnectionState::Connected;
    acct.detached_from_live = true;
    acct.history_error = Some("HTTP 502".to_owned());
    acct.topics_errors
        .insert(ChannelId(3), "HTTP 502".to_owned());
    let realm = acct.realm_url.clone();
    let mut v = tiled(locale);
    v.sync_from_app_state(&app);
    v.set_locale(locale);
    let account = app.accounts[0].id.clone();
    let prompt = SignInPrompt {
        realm_url: realm,
        reason: SignInReason::AuthRejected,
    };
    v.sign_in_required.insert(account, prompt);
    v
}

#[test]
fn failures_and_the_way_back_to_the_newest_fit_in_a_tiled_window_in_every_locale() {
    let window = [0.0, 0.0, TILED.0, TILED.1];
    for locale in supported_locales() {
        let mut rt = sized(tiled_with_failures(locale), TILED);
        assert_apart(
            &rt,
            locale,
            window,
            &[
                "org-rail",
                "conversation-header/controls/heading",
                "search/search-input",
                "messages",
                "jump-to-latest",
                "signed-out/text",
                "signed-out/sign-in-again",
                "load-error/text",
                "load-error/retry",
                "attach-error/text",
                "attach-error/dismiss",
                "composer/body",
                "controls/send",
                "status-bar",
            ],
        );
        for (banner, parts) in [
            (
                "signed-out",
                ["signed-out/text", "signed-out/sign-in-again"],
            ),
            ("load-error", ["load-error/text", "load-error/retry"]),
        ] {
            assert_apart(&rt, locale, element(&rt, banner).rect, &parts);
        }
        let list = element(&rt, "messages").rect;
        assert!(list[3] >= 60.0, "{locale}: {list:?} still shows a message");
        assert_audit_clean(&rt, locale);

        rt.click("toggle-sidebar");
        settle(&mut rt);
        let row = element(&rt, "topics-error-row").rect;
        assert!(within(row, element(&rt, "panes/sidebar").rect), "{locale}");
        assert_apart(
            &rt,
            locale,
            row,
            &["topics-error/text", "topics-error/retry"],
        );
        assert_audit_clean(&rt, locale);
    }
}

/// The widest status bar, over a feed whose messages come from Conversations with long names.
fn reconnecting_feed_fits(locale: &str) {
    let mut v = tiled(locale);
    v.status.connection = ConnectionState::Backoff {
        retry_in_ms: 128_000,
        attempt: 7,
    };
    v.status.total_unread = 128;
    v.available_update = Some(UpdateNotice {
        version: "10.20.30".to_owned(),
        notes_url: None,
        install: UpdateInstall::Manual,
    });
    v.active_view = Some(ActiveView::CombinedFeed);
    for m in &mut v.conversation.messages {
        m.conversation_label = format!("#{} › {}", "long-channel ".repeat(5), "topic ".repeat(10));
    }
    let rt = sized(v, TILED);
    let bar = element(&rt, "status-bar").rect;
    assert!(within(bar, [0.0, 0.0, TILED.0, TILED.1]), "{locale}");
    assert_apart(
        &rt,
        locale,
        [bar[0] + 12.0, bar[1], bar[2] - 24.0, bar[3]],
        &[
            "connection/dot",
            "connection/label",
            "status-right/update-available",
            "status-right/right",
        ],
    );
    let label = element(&rt, "connection/label").rect;
    assert!(label[2] >= 80.0, "{locale}: {label:?}");
    let update = element(&rt, "update-available").rect;
    let text = element(&rt, "update-available/text").rect;
    assert!(within(text, update), "{locale}: {text:?} in {update:?}");

    let pane = element(&rt, "panes/conversation").rect;
    let mut badges = 0;
    for e in rt.elements() {
        if e.exiting || !e.path.contains("/conversation-badge/open") {
            continue;
        }
        badges += 1;
        let [x, _, w, _] = e.rect;
        assert!(
            x >= pane[0] + 19.5 && x + w <= pane[0] + pane[2] - 19.5,
            "{locale}: {} {:?} leaves {pane:?}",
            e.path,
            e.rect
        );
        assert!(!e.path.ends_with("/text") || e.text_cut, "{locale}");
    }
    assert!(badges >= 2, "{locale}: a badge and its text are on screen");
    assert_audit_clean(&rt, locale);
}

#[test]
fn an_update_fits_in_a_small_window_in_every_locale() {
    // Every step with release notes, and the two that look different without them.
    let states = UPDATE_INSTALLS
        .map(|install| (install, true))
        .into_iter()
        .chain([
            (UpdateInstall::Manual, false),
            (UpdateInstall::RolledBack, false),
        ]);
    let states: Vec<(UpdateInstall, bool)> = states.collect();
    for size in [TILED, SHORT] {
        for locale in supported_locales() {
            for (install, notes) in states.iter().copied() {
                assert_update_fits(size, locale, install, notes);
            }
        }
    }
}

fn assert_update_fits(size: (f32, f32), locale: &str, install: UpdateInstall, notes: bool) {
    let what = format!("{size:?} {locale} {install:?} notes {notes}");
    let mut v = tiled(locale);
    v.status.connection = ConnectionState::Backoff {
        retry_in_ms: 128_000,
        attempt: 7,
    };
    v.status.total_unread = 128;
    v.available_update = Some(UpdateNotice {
        version: "10.20.30".to_owned(),
        notes_url: notes.then(|| "https://piluz.zune.test/notes".to_owned()),
        install,
    });
    let rt = sized(v, size);
    let bar = element(&rt, "status-bar").rect;
    assert!(within(bar, [0.0, 0.0, size.0, size.1]), "{what}: {bar:?}");
    // A tiled window has no room for the unread count next to the release notes button.
    let notes_button = notes && install != UpdateInstall::Manual;
    let count = !notes_button || size != TILED;
    assert_eq!(
        rt.find("status-right/update-notes").is_some(),
        notes_button,
        "{what}"
    );
    assert_eq!(rt.find("status-right/right").is_some(), count, "{what}");
    let mut parts = vec![
        "connection/dot",
        "connection/label",
        "status-right/update-available",
    ];
    if notes_button {
        parts.push("status-right/update-notes");
    }
    if count {
        parts.push("status-right/right");
    }
    assert_apart(
        &rt,
        &what,
        [bar[0] + 12.0, bar[1], bar[2] - 24.0, bar[3]],
        &parts,
    );
    let update = element(&rt, "update-available").rect;
    let text = element(&rt, "update-available/text").rect;
    assert!(within(text, update), "{what}: {text:?} in {update:?}");
    if matches!(install, UpdateInstall::Failed | UpdateInstall::RolledBack) {
        let row = element(&rt, "update-error-row").rect;
        assert!(
            within(row, [0.0, 0.0, size.0, bar[1] + 0.5]),
            "{what}: {row:?}"
        );
        assert_apart(
            &rt,
            &what,
            row,
            &["update-error/text", "update-error/dismiss"],
        );
    }
    assert_audit_clean(&rt, &what);
}

#[test]
fn a_window_with_nothing_open_fits_in_every_locale() {
    for locale in supported_locales() {
        let mut app = demo_daily_driver_app_state();
        app.accounts[0].set_active_view(None);
        app.accounts[0].active_conversation = None;
        app.accounts[0].realm_name = "An Organization with a rather long name ".repeat(3);
        let mut v = PiluzViewState::from_app_state(&app);
        v.set_locale(locale);
        let mut rt = sized(v, TILED);
        let note = element(&rt, "composer").rect;
        assert!(within(note, element(&rt, "panes/conversation").rect));
        let text = element(&rt, "composer/placeholder").rect;
        assert!(within(text, note), "{locale}: {text:?} in {note:?}");

        for size in [TILED, SHORT] {
            resize(&mut rt, size);
            if rt.find("panes/sidebar").is_none() {
                rt.click("toggle-sidebar");
            }
            let header = element(&rt, "sidebar-header").rect;
            let name = element(&rt, "sidebar-header/org/org-name");
            assert!(
                within(name.rect, header) && name.text_cut,
                "{locale}: {:?} in {header:?}",
                name.rect
            );
            assert_audit_clean(&rt, locale);
        }
    }
}

#[test]
fn the_sidebar_takes_turns_with_the_conversation_in_a_tiled_window() {
    let mut rt = sized(tiled("en"), TILED);
    rt.click("toggle-sidebar");
    assert!(rt.find("panes/conversation").is_none());
    let [x, _, w, _] = element(&rt, "panes/sidebar").rect;
    assert!((x + w - TILED.0).abs() < 0.5, "{x} {w}");
    assert_audit_clean(&rt, "sidebar");
    rt.click("toggle-sidebar");
    assert!(rt.find("panes/sidebar").is_none());
    assert!(rt.find("panes/conversation").is_some());

    // Picking a view goes back to the pane that shows it.
    rt.click("toggle-sidebar");
    rt.click("view-unread");
    assert_eq!(
        rt.state.pending_actions.last(),
        Some(&UiAction::OpenView(ActiveView::Unread))
    );
    assert!(rt.find("panes/sidebar").is_none());

    // A wide window shows both until the user hides the sidebar.
    let mut rt = sized(busy_header("en"), SHORT);
    assert!(rt.find("panes/sidebar").is_some());
    rt.click("toggle-sidebar");
    assert!(rt.find("panes/sidebar").is_none());
    rt.click("toggle-sidebar");
    assert!(rt.find("panes/sidebar").is_some() && rt.find("panes/conversation").is_some());
}

#[test]
fn a_delete_question_fits_in_a_tiled_window_in_every_locale() {
    let window = [0.0, 0.0, TILED.0, TILED.1];
    for locale in supported_locales() {
        let mut v = PiluzViewState::demo_write();
        v.set_locale(locale);
        v.composer.autocomplete = None;
        v.confirm_delete = Some(MessageId(107));
        let mut rt = sized(v, TILED);
        assert_apart(
            &rt,
            locale,
            window,
            &["confirm/text", "confirm-delete", "cancel-delete"],
        );
        assert_audit_clean(&rt, locale);
        if *locale == "el" {
            println!("delete, el: {:?}", element(&rt, "m107/confirm").rect);
            rt.click("cancel-delete");
            assert_eq!(rt.state.confirm_delete, None);
        } else {
            press(&mut rt, Key::Escape);
            assert_eq!(rt.state.confirm_delete, None, "{locale}");
        }
        assert!(rt.state.pending_actions.is_empty());
    }
}

#[test]
fn the_question_about_removing_an_organization_fits_in_every_locale() {
    let window = [0.0, 0.0, TILED.0, TILED.1];
    for locale in supported_locales() {
        for name in [
            "Zune Labs".to_owned(),
            "An Organization with a rather long name ".repeat(3),
            format!("https://{}.example.test/", "chat".repeat(20)),
        ] {
            let mut app = demo_daily_driver_app_state();
            app.accounts[0].realm_name = name;
            let mut v = PiluzViewState::from_app_state(&app);
            v.set_locale(locale);
            // The Conversation's own header has no part of this.
            let mut rt = sized(v, TILED);
            assert!(rt.find("remove-org").is_none(), "{locale}");
            rt.click("toggle-sidebar");
            settle(&mut rt);
            for size in [TILED, SHORT] {
                rt.set_viewport(size, 1.0);
                settle(&mut rt);
                let header = element(&rt, "sidebar-header").rect;
                assert_apart(
                    &rt,
                    locale,
                    header,
                    &["sidebar-header/app-name", "org/org-name", "remove-org"],
                );
                let [_, _, w, h] = element(&rt, "remove-org").rect;
                assert!(w >= 24.0 && h >= 24.0, "{locale}: {w} x {h}");
                let org = element(&rt, "org/org-name").rect;
                assert!(org[2] >= 90.0, "{locale}: {org:?} for the name");
                assert_audit_clean(&rt, locale);

                rt.click("remove-org");
                settle(&mut rt);
                let panel = element(&rt, "confirm-remove").rect;
                assert!(within(panel, element(&rt, "panes/sidebar").rect));
                assert_apart(
                    &rt,
                    locale,
                    panel,
                    &[
                        "confirm-remove/question",
                        "confirm-remove/body",
                        "confirm-remove-org",
                        "cancel-remove",
                    ],
                );
                for key in ["confirm-remove-org", "cancel-remove"] {
                    let button = element(&rt, key).rect;
                    let text = element(&rt, &format!("{key}/text")).rect;
                    assert!(within(text, button), "{locale}: {text:?} in {button:?}");
                }
                let lists = element(&rt, "sidebar-lists").rect;
                assert!(within(lists, window) || size == SHORT, "{locale}");
                assert!(lists[3] >= 150.0, "{locale}: {lists:?}");
                assert_audit_clean(&rt, locale);
                press(&mut rt, Key::Escape);
                settle(&mut rt);
                assert_eq!(rt.state.confirm_remove, None, "{locale}");
                assert!(rt.find("panes/sidebar").is_some(), "{locale}");
            }
        }
    }
}

#[test]
fn the_login_card_fits_in_small_windows_in_every_locale() {
    let parts = [
        "intro/title",
        "intro/hint",
        "login-card/server-url",
        "check-server",
        "login-card/email",
        "login-card/api-key",
        "sign-in",
    ];
    for size in [SHORT, TILED] {
        for locale in supported_locales() {
            for (what, mut v) in [
                ("sso", three_methods()),
                ("api key", PiluzViewState::default()),
            ] {
                v.login.open = true;
                v.set_locale(locale);
                let what = format!("{size:?} {locale} {what}");
                let rt = sized(v, size);
                let pane = element(&rt, "panes/login").rect;
                let card = element(&rt, "login-card").rect;
                assert!(
                    card[0] >= pane[0] + 15.5 && card[0] + card[2] <= pane[0] + pane[2] - 15.5,
                    "{what}: {card:?} in {pane:?}"
                );
                for e in rt.elements() {
                    let [x, _, w, _] = e.rect;
                    if !e.exiting && e.path.contains("login-card/") {
                        assert!(
                            x >= card[0] - 0.5 && x + w <= card[0] + card[2] + 0.5,
                            "{what}: {} {:?} leaves {card:?}",
                            e.path,
                            e.rect
                        );
                    }
                }
                assert_apart(&rt, &what, card, &parts);
                for key in ["check-server", "sign-in"] {
                    let button = element(&rt, key).rect;
                    let text = element(&rt, &format!("{key}/text")).rect;
                    assert!(within(text, button), "{what}: {text:?} in {button:?}");
                }
                assert_audit_clean(&rt, &what);
                if *locale == "en" {
                    println!("login card, {what}: {card:?}");
                }
            }
        }
    }
    // A wide window keeps the widths it had.
    let rt = sized(three_methods(), SHORT);
    assert_eq!(element(&rt, "login-card").rect[2], 480.0);
}

/// Browser sign-in only shows after "Check server", so the hint has to name that button as it is
/// labeled.
#[test]
fn the_login_hint_names_the_check_server_button_in_every_locale() {
    for locale in supported_locales() {
        let mut v = PiluzViewState::default();
        v.set_locale(locale);
        let hint = crate::i18n::t!(v.tr(), "login.hint");
        let button = crate::i18n::t!(v.tr(), "login.check_server");
        for part in [button, "Google", "GitHub", "SSO", "API"] {
            assert!(hint.contains(part), "{locale}: no {part:?} in {hint:?}");
        }
    }
}

#[test]
fn a_new_topic_fits_in_a_tiled_window_in_every_locale() {
    let window = [0.0, 0.0, TILED.0, TILED.1];
    for channel in [
        "general",
        "a-channel-name-26-chars-xx",
        &"long-name-".repeat(6),
    ] {
        for locale in supported_locales() {
            let mut v = PiluzViewState::demo_daily_driver();
            v.set_locale(locale);
            v.enter_new_topic(ChannelId(3), channel.to_owned());
            let rt = sized(v, TILED);
            assert_apart(
                &rt,
                locale,
                window,
                &[
                    "new-topic-row/title",
                    "topic-name",
                    "leave-new-topic",
                    "composer/body",
                    "controls/send",
                    "status-bar",
                ],
            );
            let field = element(&rt, "topic-name").rect;
            assert!(field[2] >= 159.5, "{locale}: {field:?}");
            // The field and Cancel move to a second line before the Channel's name is cut short.
            let title = element(&rt, "new-topic-row/title").rect;
            assert!(
                channel == "general" || title[2] >= 180.0,
                "{locale}: {title:?}"
            );
            assert_audit_clean(&rt, locale);
            if *locale == "de" {
                println!("{channel}, de: topic field {field:?}");
            }
        }
    }
}

#[test]
fn a_long_draft_shrinks_the_emoji_picker_before_it_hides_send() {
    let window = [0.0, 0.0, TILED.0, TILED.1];
    for lines in [1, 5, 8, 14] {
        let mut v = PiluzViewState::demo_daily_driver();
        v.composer.body = TextEdit::new(vec!["a line of text"; lines].join("\n"));
        v.open_emoji_picker(EmojiPickerTarget::Composer);
        let mut rt = sized(v, TILED);
        let picker = element(&rt, "emoji-picker").rect;
        println!(
            "{lines} lines: picker {picker:?}, send {:?}",
            element(&rt, "controls/send").rect
        );
        assert!(picker[3] >= EMOJI_PICKER_MIN_HEIGHT - 0.5, "{picker:?}");
        assert_apart(
            &rt,
            "window",
            window,
            &[
                "conversation-header",
                "emoji-picker",
                "composer/body",
                "controls/attach",
                "controls/emoji",
                "controls/send",
                "status-bar",
            ],
        );
        assert_apart(
            &rt,
            "picker",
            picker,
            &["emoji-header", "emoji-search", "emoji-scroll"],
        );
        assert!(element(&rt, "emoji-search").rect[3] >= 29.5);
        assert!(element(&rt, "emoji-scroll").rect[3] >= 24.0);
        rt.click("emoji-grid/emoji-0");
        assert!(rt.state.emoji_picker.is_none());
    }
}

#[test]
fn many_organizations_leave_the_sidebar_button_in_reach() {
    let mut v = busy_header("en");
    let tile = v.organizations[1].clone();
    for i in 0..14 {
        let mut org = tile.clone();
        org.account_id = zmodel::AccountId(format!("extra-{i}"));
        v.organizations.push(org);
    }
    let mut rt = sized(v, TILED);
    assert_apart(
        &rt,
        "rail",
        [0.0, 0.0, TILED.0, TILED.1],
        &["toggle-sidebar", "org-demo", "status-bar"],
    );
    let [_, _, w, h] = element(&rt, "toggle-sidebar").rect;
    assert_eq!((w, h), (40.0, 40.0));
    rt.click("toggle-sidebar");
    assert!(rt.find("panes/sidebar").is_some());
}

#[test]
fn ten_organizations_scroll_and_leave_the_add_button_in_the_window() {
    let window = [0.0, 0.0, TILED.0, TILED.1];
    let mut v = busy_header("en");
    let tile = v.organizations[1].clone();
    v.organizations.truncate(1);
    for i in 2..=10 {
        let mut org = tile.clone();
        org.account_id = zmodel::AccountId(format!("extra-{i}"));
        v.organizations.push(org);
    }
    let mut rt = sized(v, TILED);
    let rail = [
        "toggle-sidebar",
        "org-rail/org-tiles",
        "add-org",
        "mute-notifications",
        "open-settings",
        "status-bar",
    ];
    assert_apart(&rt, "rail", window, &rail);
    let tiles = element(&rt, "org-rail/org-tiles").rect;
    let last = "org-tiles/org-extra-10";
    let badge = element(&rt, "org-demo/unread").rect;
    assert!(within(badge, tiles), "{badge:?} in {tiles:?}");
    assert!(!within(element(&rt, last).rect, tiles), "too many to show");

    let (x, y) = (tiles[0] + tiles[2] / 2.0, tiles[1] + tiles[3] / 2.0);
    rt.pointer_move(x, y);
    for _ in 0..10 {
        rt.wheel(x, y, -60.0);
        frames(&mut rt, 2);
    }
    assert!(within(element(&rt, last).rect, tiles), "the rail scrolls");
    assert_apart(&rt, "scrolled rail", window, &rail);
    assert_audit_clean(&rt, "rail");
    tap(&mut rt, last);
    assert!(matches!(
        rt.state.pending_actions.last(),
        Some(UiAction::SelectAccount(id)) if id.0 == "extra-10"
    ));
    tap(&mut rt, "mute-notifications");
    assert!(rt.state.notifications_muted);
    tap(&mut rt, "open-settings");
    assert!(rt.state.show_settings);
    rt.state.show_settings = false;
    settle(&mut rt);
    tap(&mut rt, "add-org");
    assert!(rt.state.login.open);

    // With room to spare, the add button follows the last tile.
    let rt = sized(busy_header("en"), TILED);
    let labs = element(&rt, "org-tiles/org-labs").rect;
    let add = element(&rt, "add-org").rect;
    assert!(add[1] - (labs[1] + labs[3]) < 20.0, "{labs:?} {add:?}");
}

#[test]
fn a_long_custom_emoji_name_stays_inside_the_picker() {
    let mut app = demo_daily_driver_app_state();
    app.accounts[0].set_custom_emoji(vec![CustomEmoji {
        id: "1".to_owned(),
        name: "x".repeat(64),
        source_url: "/user_avatars/2/emoji/images/1.png".to_owned(),
        deactivated: false,
    }]);
    for size in [TILED, SHORT] {
        let mut v = PiluzViewState::from_app_state(&app);
        v.open_emoji_picker(EmojiPickerTarget::Composer);
        if let Some(picker) = &mut v.emoji_picker {
            picker.search.replace_text("xxx");
        }
        let rt = sized(v, size);
        let grid = element(&rt, "emoji-grid").rect;
        for key in ["emoji-grid/emoji-0", "emoji-0/glyph"] {
            let rect = element(&rt, key).rect;
            assert!(within(rect, grid), "{size:?}: {key} {rect:?} in {grid:?}");
        }
    }
}

pub(crate) fn press(rt: &mut Runtime<PiluzViewState>, key: Key) {
    rt.key(KeyEvent::from(key));
    frames(rt, 2);
}

pub(crate) fn resize(rt: &mut Runtime<PiluzViewState>, size: (f32, f32)) {
    rt.set_viewport(size, 1.0);
    settle(rt);
}

/// Which of the sidebar and the Conversation are on screen.
fn panes(rt: &Runtime<PiluzViewState>) -> (bool, bool) {
    (
        rt.find("panes/sidebar").is_some(),
        rt.find("panes/conversation").is_some(),
    )
}

#[test]
fn a_sidebar_choice_does_not_stick_at_another_width() {
    // Opened and closed while narrow, shown when wide, hidden when narrow again.
    let mut rt = sized(busy_header("en"), TILED);
    rt.click("toggle-sidebar");
    assert_eq!(panes(&rt), (true, false));
    rt.click("toggle-sidebar");
    assert_eq!(panes(&rt), (false, true));
    resize(&mut rt, SHORT);
    assert_eq!(panes(&rt), (true, true), "wide after narrow");
    resize(&mut rt, TILED);
    assert_eq!(panes(&rt), (false, true), "narrow again");

    // Hidden and shown while wide, the Conversation alone when narrow, both when wide again.
    let mut rt = sized(busy_header("en"), SHORT);
    rt.click("toggle-sidebar");
    assert_eq!(panes(&rt), (false, true));
    rt.click("toggle-sidebar");
    assert_eq!(panes(&rt), (true, true));
    resize(&mut rt, TILED);
    assert_eq!(panes(&rt), (false, true), "narrow after wide");
    resize(&mut rt, SHORT);
    assert_eq!(panes(&rt), (true, true), "wide again");
}

/// A tiled window with the user's message 107 in its edit box, and the sidebar opened over it.
fn edit_under_the_sidebar() -> Runtime<PiluzViewState> {
    let mut app = demo_daily_driver_app_state();
    app.accounts[0].editing = Some(EditMessageState {
        message_id: MessageId(107),
        loading: false,
        loaded: true,
        saving: false,
        content: DraftText("a rewrite".to_owned()),
        error: None,
    });
    let mut rt = sized(PiluzViewState::from_app_state(&app), TILED);
    assert!(rt.find("m107/edit/edit-input").is_some());
    rt.click("toggle-sidebar");
    assert_eq!(panes(&rt), (true, false));
    rt
}

#[test]
fn escape_closes_a_covering_sidebar_and_keeps_the_edit_behind_it() {
    let mut rt = edit_under_the_sidebar();
    press(&mut rt, Key::Escape);
    settle(&mut rt);
    assert_eq!(panes(&rt), (false, true));
    assert!(rt.state.pending_actions.is_empty(), "the edit is kept");
    assert_eq!(rt.state.edit_box.text.text, "a rewrite");
    // On screen again, it is what Escape cancels.
    press(&mut rt, Key::Escape);
    assert_eq!(rt.state.pending_actions, [UiAction::CancelEditMessage]);

    // Beside the Conversation the sidebar covers nothing, however it got there.
    let mut rt = edit_under_the_sidebar();
    resize(&mut rt, SHORT);
    assert_eq!(panes(&rt), (true, true));
    press(&mut rt, Key::Escape);
    assert_eq!(rt.state.pending_actions, [UiAction::CancelEditMessage]);
}

#[test]
fn search_and_reply_keys_leave_a_covering_sidebar() {
    let mut rt = edit_under_the_sidebar();
    type_text(&mut rt, "/");
    settle(&mut rt);
    assert_eq!(panes(&rt), (false, true));
    type_text(&mut rt, "ana");
    assert_eq!(rt.state.search.text, "ana");

    let mut rt = edit_under_the_sidebar();
    let draft = rt.state.composer.body.text.clone();
    type_text(&mut rt, "r");
    settle(&mut rt);
    assert_eq!(panes(&rt), (false, true));
    type_text(&mut rt, "ok");
    assert_eq!(rt.state.composer.body.text.len(), draft.len() + 2);
    assert_eq!(rt.state.edit_box.text.text, "a rewrite");

    // `r` on a message selected in a feed opens its Conversation, not the sidebar over it.
    let mut rt = sized(busy_header("en"), TILED);
    rt.update(|s, _tx| {
        s.active_view = Some(ActiveView::CombinedFeed);
        s.selected_message_index = Some(0);
    });
    settle(&mut rt);
    rt.click("toggle-sidebar");
    type_text(&mut rt, "r");
    settle(&mut rt);
    assert_eq!(panes(&rt), (false, true));
    assert!(matches!(
        rt.state.pending_actions.last(),
        Some(UiAction::OpenConversation(_))
    ));
}

/// An all-Organizations search with its toggle, its badge, and rows from Organizations with long
/// names, in a tiled and in a short window.
#[test]
fn an_all_organizations_search_fits_in_every_locale() {
    for size in [TILED, SHORT] {
        for locale in supported_locales() {
            let what = format!("{size:?} {locale}");
            let mut v = searched_view();
            v.set_locale(locale);
            for m in &mut v.conversation.messages {
                m.conversation_label =
                    format!("{} · {}", "Long Name ".repeat(9), "topic ".repeat(9));
            }
            let rt = sized(v, size);
            let window = [0.0, 0.0, size.0, size.1];
            assert_apart(
                &rt,
                &what,
                window,
                &[
                    "org-rail",
                    "conversation-header",
                    "search-all-orgs",
                    "search-local",
                    "messages",
                    "composer/hint",
                    "status-bar",
                ],
            );
            let toggle = element(&rt, "search-all-orgs");
            assert!(toggle.rect[3] >= 24.0, "{what}: {:?}", toggle.rect);
            assert!(
                within(element(&rt, "search-all-orgs/text").rect, toggle.rect),
                "{what}"
            );
            for label in ["search-all-orgs/text", "search-local/text"] {
                assert!(!element(&rt, label).text_cut, "{what}: {label} is cut");
            }
            let list = element(&rt, "messages").rect;
            assert!(list[3] >= 120.0, "{what}: {list:?}");
            let pane = element(&rt, "panes/conversation").rect;
            let badges: Vec<_> = rt
                .elements()
                .into_iter()
                .filter(|e| !e.exiting && e.path.ends_with("/conversation-badge/open"))
                .collect();
            assert!(!badges.is_empty(), "{what}");
            for e in badges {
                let [x, _, w, _] = e.rect;
                let (left, right) = (pane[0] + 19.5, pane[0] + pane[2] - 19.5);
                assert!(
                    x >= left && x + w <= right,
                    "{what}: {} {:?}",
                    e.path,
                    e.rect
                );
            }
            assert_audit_clean(&rt, &what);
        }
    }
}

/// The lines under the badge of a local search: that filters were ignored, and which Organizations
/// could not be searched. Then the empty pane of a search for filters alone.
#[test]
fn the_notes_of_a_local_search_fit_in_every_locale() {
    for size in [TILED, SHORT] {
        for locale in supported_locales() {
            let what = format!("{size:?} {locale}");
            let window = [0.0, 0.0, size.0, size.1];
            let [mut noted, mut no_words] = noted_views();
            noted.set_locale(locale);
            no_words.set_locale(locale);

            let rt = sized(noted, size);
            assert_apart(
                &rt,
                &what,
                window,
                &[
                    "org-rail",
                    "conversation-header",
                    "search-all-orgs",
                    "search-local",
                    "search-filters-ignored",
                    "search-skipped",
                    "messages",
                    "composer/hint",
                    "status-bar",
                ],
            );
            let pane = element(&rt, "panes/conversation").rect;
            let inner = [pane[0] + 20.0, pane[1], pane[2] - 40.0, pane[3]];
            for note in ["search-filters-ignored", "search-skipped"] {
                let text = element(&rt, &format!("{note}/text"));
                assert!(!text.text_cut, "{what}: {note} is cut");
                assert!(
                    within(text.rect, inner) && within(text.rect, element(&rt, note).rect),
                    "{what}: {note} {:?}",
                    text.rect
                );
            }
            let list = element(&rt, "messages").rect;
            assert!(list[3] >= 120.0, "{what}: {list:?}");
            assert_audit_clean(&rt, &what);

            let rt = sized(no_words, size);
            let shown = ["search-skipped", "feed-empty/title", "feed-empty/body"];
            assert_apart(&rt, &what, window, &shown);
            let body = element(&rt, "feed-empty/body");
            assert!(!body.text_cut, "{what}");
            assert!(within(body.rect, pane), "{what}: {:?}", body.rect);
            assert_audit_clean(&rt, &what);
        }
    }
}
