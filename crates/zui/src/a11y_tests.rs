//! WCAG 2.2 AA: Rune's full accessibility audit over every major UI state, and keyboard
//! operation of the main controls.
//!
//! The message list is a virtual list, so the audit sees only the rows mounted around the
//! viewport. [`audit_message_list`] scrolls from the newest message to the "Load older" row
//! and audits each window on the way.

use rune::{A11yAuditOptions, A11yAuditRule, A11yIssue, Key, KeyEvent, Mods, Runtime, TextEdit};
use zmodel::{
    ActiveView, AppState, ConnectionState, DraftKey, DraftText, EditMessageState, MessageId,
    MessageView, SendState, UploadState, WriteError,
};
use zmodel::{ChannelId, ConversationKey};

use crate::settings::SettingsSection;
use crate::tests::{frames, runtime};
use crate::{
    EmojiPickerTarget, OutboxRow, OutboxStatus, PiluzViewState, SignInPrompt, SignInReason,
    UpdateInstall, UpdateNotice, UpdateProgress, UpdateStep, demo_daily_driver_app_state,
    demo_write_app_state,
};

/// Every step of an [`UpdateNotice`].
const fn downloading(step: UpdateStep, percent: Option<u8>) -> UpdateInstall {
    UpdateInstall::Downloading(UpdateProgress { step, percent })
}

pub(crate) const UPDATE_INSTALLS: [UpdateInstall; 10] = [
    UpdateInstall::Manual,
    UpdateInstall::Available,
    downloading(UpdateStep::Downloading, None),
    downloading(UpdateStep::Downloading, Some(62)),
    downloading(UpdateStep::Preparing, None),
    UpdateInstall::Ready,
    UpdateInstall::Restarting,
    UpdateInstall::Failed,
    UpdateInstall::RestartFailed,
    UpdateInstall::RolledBack,
];

fn describe(issue: &A11yIssue) -> String {
    format!(
        "{:?} key={:?} role={} {}",
        issue.rule, issue.key, issue.role, issue.detail
    )
}

/// Roles whose accessible name WCAG 2.5.3 (label in name) applies to.
const CONTROL_ROLES: &[&str] = &[
    "button", "link", "checkbox", "switch", "tab", "menuitem", "radio", "option",
];

/// `s` in lower case with single spaces, without the invisible direction isolates that Rune's
/// own audit ignores too.
fn words(s: &str) -> String {
    s.replace(|c| matches!(c, '\u{2066}'..='\u{2069}'), "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// WCAG 2.5.3 for controls whose visible text is hidden from the accessibility tree.
///
/// Rune's `LabelInNameMismatch` compares a control's label with its *exposed* descendant text,
/// so a button that draws "Edit" through an `a11y_hidden` text child is never checked. Here the
/// first drawn word inside each labelled control must start its label. Counts, emoji glyphs and
/// avatar initials are not text labels and are skipped; punctuation
/// around a word (`+ New topic`, `:shipit:`) is trimmed.
fn hidden_label_in_name(rt: &Runtime<PiluzViewState>) -> Vec<String> {
    let elements = rt.elements();
    let mut issues = Vec::new();
    for control in elements
        .iter()
        .filter(|e| !e.exiting && CONTROL_ROLES.contains(&e.role))
    {
        let Some(label) = control.label.as_deref() else {
            continue;
        };
        let prefix = format!("{}/", control.path);
        let shown = elements
            .iter()
            .filter(|e| !e.exiting && e.path.starts_with(&prefix))
            .filter(|e| e.key.as_deref() != Some("initials"))
            .filter_map(|e| e.text.as_deref())
            .map(|t| t.trim_matches(|c: char| !c.is_alphanumeric()))
            .find(|t| t.chars().any(char::is_alphabetic));
        if let Some(shown) = shown
            && !words(label.trim_start_matches(|c: char| !c.is_alphanumeric()))
                .starts_with(&words(shown))
        {
            issues.push(format!(
                "HiddenLabelInName path={:?} role={} label {label:?} does not start with drawn text {shown:?}",
                control.path, control.role
            ));
        }
    }
    issues
}

/// Controls nested inside other controls. Assistive technology reads a button's content as
/// its name, so an inner button is not reachable on its own; Rune's audit does not flag this.
fn nested_controls(rt: &Runtime<PiluzViewState>) -> Vec<String> {
    let elements = rt.elements();
    let controls: Vec<&str> = elements
        .iter()
        .filter(|e| !e.exiting && CONTROL_ROLES.contains(&e.role))
        .map(|e| e.path.as_str())
        .collect();
    let mut issues = Vec::new();
    for inner in &controls {
        if let Some(outer) = controls
            .iter()
            .find(|outer| inner.starts_with(&format!("{outer}/")))
        {
            issues.push(format!("NestedControl {inner:?} inside {outer:?}"));
        }
    }
    issues
}

fn audit(rt: &Runtime<PiluzViewState>) -> Vec<String> {
    let mut issues: Vec<String> = rt
        .a11y_audit_with(&A11yAuditOptions::all())
        .iter()
        .map(describe)
        .collect();
    issues.extend(hidden_label_in_name(rt));
    issues.extend(nested_controls(rt));
    issues
}

/// Every issue the audit reports on the current frame and on each window of the message list,
/// without repeats.
fn audit_message_list(rt: &mut Runtime<PiluzViewState>) -> Vec<String> {
    let mut all = audit(rt);
    let Some((x, y)) = rt.find("messages") else {
        return all;
    };
    rt.pointer_move(x, y);
    frames(rt, 1);
    for _ in 0..60 {
        let reached_top = rt.find("older").is_some();
        rt.wheel(x, y, 240.0);
        frames(rt, 3);
        for issue in audit(rt) {
            if !all.contains(&issue) {
                all.push(issue);
            }
        }
        if reached_top {
            break;
        }
    }
    all
}

pub(crate) fn assert_clean(name: &str, state: PiluzViewState) {
    let mut rt = runtime(state);
    let issues = audit_message_list(&mut rt);
    assert!(
        issues.is_empty(),
        "{name}: {} WCAG 2.2 AA issue(s):\n  {}",
        issues.len(),
        issues.join("\n  ")
    );
}

fn skeleton() -> PiluzViewState {
    PiluzViewState::from_app_state(&AppState::default())
}

fn login_open() -> PiluzViewState {
    let mut v = skeleton();
    v.open_login_if_empty();
    v
}

#[test]
fn skeleton_passes_the_audit() {
    assert_clean("skeleton", skeleton());
}

#[test]
fn login_form_states_pass_the_audit() {
    assert_clean("login", login_open());

    let mut with_error = login_open();
    with_error.login.error = Some("The server rejected the API key.".to_owned());
    with_error.login.submitting = true;
    assert_clean("login error, submitting", with_error);

    assert_clean("login SSO", PiluzViewState::demo_login_sso());

    let mut explained = PiluzViewState::demo_login_sso();
    explained.login.sso_info_open = true;
    assert_clean("login SSO explained", explained);

    let mut sso_error = PiluzViewState::demo_login_sso();
    sso_error.login.sso_error = Some("The server did not answer.".to_owned());
    sso_error.shared.zulip_scheme.status = Some("Another app still owns zulip:// links.".into());
    assert_clean("login SSO error", sso_error);

    let mut checking = PiluzViewState::demo_login_sso();
    checking.login.sso_methods.clear();
    checking.login.sso_checking = true;
    assert_clean("login SSO checking", checking);

    let mut opted_in = PiluzViewState::demo_login_sso();
    opted_in.shared.zulip_scheme.opted_in = true;
    opted_in.shared.zulip_scheme.owned_by_other = false;
    assert_clean("login SSO opted in", opted_in.clone());

    let mut waiting = opted_in;
    waiting.login.sso_in_progress = Some("GitHub".to_owned());
    assert_clean("login SSO in progress", waiting);
}

/// The rich demo with its spoiler open and every referenced image decoded, so the audit sees
/// the spoiler's content and the loaded images, not the placeholders.
fn rich_decoded() -> PiluzViewState {
    let mut v = PiluzViewState::demo_rich();
    v.open_spoilers.insert((MessageId(103), 0));
    for url in v.referenced_media_urls() {
        v.insert_media(url, rune::Pixels::from_rgba(4, 3, vec![200; 4 * 3 * 4]), 0);
    }
    v
}

#[test]
fn rich_and_live_demos_pass_the_audit() {
    assert_clean("demo_rich", PiluzViewState::demo_rich());
    let decoded = rich_decoded();
    assert!(!decoded.media.is_empty());
    assert_clean("demo_rich open spoiler, images decoded", decoded);
    assert_clean("demo_live", PiluzViewState::demo_live());
}

#[test]
fn write_demo_states_pass_the_audit() {
    let write = PiluzViewState::demo_write();
    assert!(write.composer.autocomplete.is_some());
    assert_clean("demo_write autocomplete", write);

    let mut picker = PiluzViewState::demo_write();
    picker.open_emoji_picker(EmojiPickerTarget::Composer);
    assert_clean("demo_write emoji picker", picker);

    let mut reaction = PiluzViewState::demo_write();
    reaction.open_emoji_picker(EmojiPickerTarget::Reaction(MessageId(107)));
    assert_clean("demo_write reaction picker", reaction);

    let mut confirm = PiluzViewState::demo_write();
    confirm.confirm_delete = Some(MessageId(107));
    assert_clean("demo_write delete confirmation", confirm);

    let mut new_topic = PiluzViewState::demo_write();
    new_topic.enter_new_topic(zmodel::ChannelId(3), "general".to_owned());
    assert_clean("demo_write new topic", new_topic);

    let mut app = demo_write_app_state();
    app.accounts[0].editing = Some(EditMessageState {
        message_id: MessageId(107),
        loading: false,
        loaded: true,
        saving: false,
        content: DraftText("Composer next: mentions and emoji.".to_owned()),
        error: Some("The server refused the edit.".to_owned()),
    });
    assert_clean("demo_write edit box", PiluzViewState::from_app_state(&app));

    let mut app = demo_write_app_state();
    let acct = &mut app.accounts[0];
    acct.connection = ConnectionState::Offline;
    if let Some(open) = acct.active_conversation.clone() {
        acct.send_state = SendState::Failed {
            key: DraftKey::Conversation(open),
            error: "Offline. Connect and try again.".to_owned(),
        };
    }
    acct.upload_state = UploadState::Failed {
        reason: "The file is too large.".to_owned(),
    };
    acct.write_error = Some(WriteError::Other("The reaction did not save.".to_owned()));
    let mut banners = PiluzViewState::from_app_state(&app);
    banners.composer.attach_error = Some("The file picker did not open.".to_owned());
    assert_clean("demo_write banners", banners);
}

/// Every state a message on its way can be in, two of them with the same text.
#[test]
fn audit_is_clean_with_messages_on_their_way() {
    for (name, statuses) in [
        (
            "waiting",
            vec![
                OutboxStatus::Sent,
                OutboxStatus::Checking,
                OutboxStatus::Sending,
                OutboxStatus::Queued,
            ],
        ),
        (
            "failed",
            vec![
                OutboxStatus::NoAnswer,
                OutboxStatus::MaybeSent,
                OutboxStatus::Refused("HTTP 400 (BAD_REQUEST)".to_owned()),
            ],
        ),
    ] {
        let mut v = PiluzViewState::demo_write();
        v.conversation.messages.truncate(1);
        v.conversation.outbox = statuses
            .into_iter()
            .enumerate()
            .map(|(i, status)| OutboxRow {
                local_id: format!("local-{i}"),
                sender: "Cordelia Lear".to_owned(),
                text: format!("message {i} on its way, https://chat.example.com/{i}"),
                timestamp: 1_800_000_000,
                can_cancel: !matches!(status, OutboxStatus::Sent | OutboxStatus::Sending),
                status,
            })
            .collect();
        assert_clean(&format!("messages {name}"), v.clone());
        let rt = runtime(v);
        for i in 0..rt.state.conversation.outbox.len() {
            assert!(
                rt.find(&format!("echo-local-{i}/body")).is_some(),
                "{name} {i}"
            );
        }
    }
}

/// The write demo with the composer ending in `@Sam`, which matches two users named
/// "Sam Smith".
fn demo_write_at_sam() -> PiluzViewState {
    let mut v = PiluzViewState::demo_write();
    v.composer.body.replace_text("Ping @Sam");
    let end = v.composer.body.text.len();
    v.composer.body.set_caret(end);
    v.refresh_autocomplete();
    v
}

fn option_labels(rt: &Runtime<PiluzViewState>) -> Vec<String> {
    rt.elements()
        .into_iter()
        .filter(|e| !e.exiting && e.role == "option")
        .filter_map(|e| e.label)
        .collect()
}

#[test]
fn users_with_the_same_name_get_distinct_options() {
    let v = demo_write_at_sam();
    let rt = runtime(v.clone());
    let labels = option_labels(&rt);
    let sams: Vec<&String> = labels
        .iter()
        .filter(|l| l.starts_with("Sam Smith"))
        .collect();
    assert_eq!(sams.len(), 2, "{labels:?}");
    assert_ne!(sams[0], sams[1], "{labels:?}");
    let duplicates: Vec<A11yIssue> = rt
        .a11y_audit_with(&A11yAuditOptions::all())
        .into_iter()
        .filter(|i| i.rule == A11yAuditRule::DuplicateSiblingName)
        .collect();
    assert!(
        duplicates.is_empty(),
        "{}",
        duplicates
            .iter()
            .map(describe)
            .collect::<Vec<_>>()
            .join("\n")
    );
    assert_clean("demo_write @Sam", v.clone());

    // The detail that tells them apart is translated.
    let rt = runtime(in_locale(v, "es"));
    let labels = option_labels(&rt);
    assert!(
        labels.iter().any(|l| l.starts_with("Sam Smith, Usuario ")),
        "{labels:?}"
    );
}

/// The daily-driver demo with `view` open, its feed filled with the open Topic's messages.
fn daily_view(view: ActiveView) -> PiluzViewState {
    let mut app = demo_daily_driver_app_state();
    let acct = &mut app.accounts[0];
    let messages: Vec<MessageView> = acct.messages.iter().cloned().collect();
    let search = matches!(view, ActiveView::Search { .. });
    let unread = matches!(view, ActiveView::Unread | ActiveView::Drafts);
    acct.drafts.insert(
        DraftKey::Conversation(ConversationKey::channel_topic(
            ChannelId(9),
            "rollback plan",
        )),
        DraftText("The first line of a Draft".to_owned()),
    );
    acct.set_active_view(Some(view));
    if !unread {
        acct.feed_messages = messages;
    }
    acct.search_is_local = search;
    PiluzViewState::from_app_state(&app)
}

fn channel_menu_open() -> PiluzViewState {
    let mut v = PiluzViewState::demo_daily_driver();
    if let Some(id) = v.sidebar.channels.first().map(|c| c.id) {
        v.open_overlay(crate::ActiveOverlay::ChannelMenu(id));
    }
    v
}

fn channel_customize_open() -> PiluzViewState {
    let mut v = PiluzViewState::demo_daily_driver();
    if let Some(id) = v.sidebar.channels.first().map(|c| c.id) {
        v.open_overlay(crate::ActiveOverlay::ChannelCustomize(
            crate::ChannelCustomizeState {
                channel_id: id,
                emoji_category: 0,
            },
        ));
    }
    v
}

fn message_menu_open() -> PiluzViewState {
    let mut v = PiluzViewState::demo_daily_driver();
    v.reminders_supported = true;
    v.open_message_menu(MessageId(107));
    v
}

fn frequency_menu_open() -> PiluzViewState {
    let mut v = PiluzViewState::demo_daily_driver();
    v.open_settings_at(SettingsSection::About);
    if let Some(settings) = v.settings_overlay_mut() {
        settings.menu = Some(crate::SettingsMenu::UpdateFrequency);
    }
    v
}

#[test]
fn every_section_of_settings_passes_the_audit() {
    for section in SettingsSection::ALL {
        let mut v = PiluzViewState::demo_settings();
        v.open_settings_at(section);
        assert_clean(section.key(), v);
    }
}

#[test]
fn daily_driver_views_pass_the_audit() {
    assert_clean("demo_daily_driver", PiluzViewState::demo_daily_driver());
    for view in [
        ActiveView::Unread,
        ActiveView::Drafts,
        ActiveView::Mentions,
        ActiveView::Starred,
        ActiveView::CombinedFeed,
        ActiveView::Search {
            query: "offsite".to_owned(),
        },
    ] {
        let name = format!("demo_daily_driver {view:?}");
        assert_clean(&name, daily_view(view));
    }

    let mut empty = demo_daily_driver_app_state();
    empty.accounts[0].set_active_view(Some(ActiveView::Starred));
    assert_clean(
        "demo_daily_driver empty Starred",
        PiluzViewState::from_app_state(&empty),
    );
    empty.accounts[0].feed_loading = true;
    assert_clean(
        "demo_daily_driver loading feed",
        PiluzViewState::from_app_state(&empty),
    );

    assert_clean("demo_daily_driver channel menu", channel_menu_open());
    assert_clean(
        "demo_daily_driver channel customize",
        channel_customize_open(),
    );
    assert_clean("demo_daily_driver message menu", message_menu_open());
    assert_clean("Settings update frequency menu", frequency_menu_open());

    let mut help = PiluzViewState::demo_daily_driver();
    help.open_shortcuts_help();
    assert_clean("demo_daily_driver shortcuts help", help);

    for install in UPDATE_INSTALLS {
        for notes in [true, false] {
            let mut update = PiluzViewState::demo_daily_driver();
            update.shared.available_update = Some(UpdateNotice {
                version: "0.2.0".to_owned(),
                notes_url: notes.then(|| "https://piluz.zune.test/notes".to_owned()),
                install,
            });
            let name = format!("demo_daily_driver update {install:?}, notes {notes}");
            assert_clean(&name, update);
        }
    }
}

/// The daily driver after failed fetches: the open Conversation or feed, and a Channel's Topics,
/// did not load, the message list is detached from the newest messages, and the server refused
/// the sign-in.
fn failed_fetches(view: Option<ActiveView>) -> PiluzViewState {
    let mut app = demo_daily_driver_app_state();
    let acct = &mut app.accounts[0];
    acct.connection = ConnectionState::Connected;
    let feed = view.is_some();
    if feed {
        acct.set_active_view(view);
        acct.feed_error = Some("HTTP 502".to_owned());
    } else {
        acct.history_error = Some("HTTP 502".to_owned());
        acct.detached_from_live = true;
    }
    acct.topics_errors
        .insert(zmodel::ChannelId(3), "HTTP 502".to_owned());
    let (account, realm) = (acct.id.clone(), acct.realm_url.clone());
    let mut v = PiluzViewState::from_app_state(&app);
    if !feed {
        let prompt = SignInPrompt {
            realm_url: realm,
            reason: SignInReason::AuthRejected,
        };
        v.shared.sign_in_required.insert(account, prompt);
    }
    v
}

#[test]
fn failed_fetches_pass_the_audit() {
    for locale in ["en"].into_iter().chain(TRANSLATED) {
        for (name, v) in [
            ("Conversation", failed_fetches(None)),
            ("Starred", failed_fetches(Some(ActiveView::Starred))),
        ] {
            assert_clean(
                &format!("failed fetches, {name} {locale}"),
                in_locale(v, locale),
            );
        }
    }
}

/// The daily driver asking whether to remove the Organization on screen.
fn removing_an_organization() -> PiluzViewState {
    let mut v = PiluzViewState::demo_daily_driver();
    v.confirm_remove = v.active_account().cloned();
    assert!(v.confirm_remove.is_some());
    v
}

#[test]
fn removing_an_organization_passes_the_audit() {
    for locale in ["en"].into_iter().chain(TRANSLATED) {
        for (name, v) in [
            ("Remove button", PiluzViewState::demo_daily_driver()),
            ("Remove question", removing_an_organization()),
        ] {
            let v = in_locale(v, locale);
            let rt = runtime(v.clone());
            let mut rt = rt;
            if name == "Remove button" {
                rt.click("org-switcher-trigger");
                frames(&mut rt, 2);
            }
            let shown: Vec<&str> = ["remove-org", "confirm-remove-org", "cancel-remove"]
                .into_iter()
                .filter(|key| rt.find(key).is_some())
                .collect();
            let want: &[&str] = match name {
                "Remove button" => &["remove-org"],
                _ => &["confirm-remove-org", "cancel-remove"],
            };
            assert_eq!(shown, want, "{name} {locale}");
            for e in rt.elements() {
                if shown.iter().any(|key| e.path.ends_with(key)) {
                    let [_, _, w, h] = e.rect;
                    assert!(w >= 24.0 && h >= 24.0, "{} {locale}: {w} x {h}", e.path);
                }
            }
            assert_clean(&format!("{name} {locale}"), v);
        }
    }
}

#[test]
fn arabic_messages_pass_the_audit() {
    assert_clean("demo_rtl", PiluzViewState::demo_rtl());
}

/// The locales with real translations, so their text, not the English fallback, is audited.
pub(crate) const TRANSLATED: [&str; 3] = ["es", "it", "pt"];

pub(crate) fn in_locale(mut v: PiluzViewState, locale: &str) -> PiluzViewState {
    v.set_locale(locale);
    v
}

fn assert_translated_states(locale: &str) {
    let check = |name: &str, v: PiluzViewState| {
        assert_clean(&format!("{name} {locale}"), in_locale(v, locale));
    };
    check("demo_live", PiluzViewState::demo_live());
    check("login SSO", PiluzViewState::demo_login_sso());
    check("login SSO explained", {
        let mut v = PiluzViewState::demo_login_sso();
        v.login.sso_info_open = true;
        v
    });
    check("login SSO allowed", {
        let mut v = PiluzViewState::demo_login_sso();
        v.shared.zulip_scheme.opted_in = true;
        v
    });
    check("login SSO waiting", {
        let mut v = PiluzViewState::demo_login_sso();
        v.shared.zulip_scheme.opted_in = true;
        v.login.sso_in_progress = Some("GitHub".to_owned());
        v
    });
    check("demo_rich open spoiler, images decoded", rich_decoded());
    check("demo_write autocomplete", PiluzViewState::demo_write());
    check("demo_daily_driver channel menu", channel_menu_open());
    check("demo_daily_driver message menu", message_menu_open());
    check("Settings update frequency menu", frequency_menu_open());
    check("demo_write emoji picker", {
        let mut v = PiluzViewState::demo_write();
        v.open_emoji_picker(EmojiPickerTarget::Composer);
        v
    });
    check("demo_write delete confirmation", {
        let mut v = PiluzViewState::demo_write();
        v.confirm_delete = Some(MessageId(107));
        v
    });
    check("demo_write new topic", {
        let mut v = PiluzViewState::demo_write();
        v.enter_new_topic(zmodel::ChannelId(3), "general".to_owned());
        v
    });
    check("demo_daily_driver Unread", daily_view(ActiveView::Unread));
    check(
        "demo_daily_driver Search",
        daily_view(ActiveView::Search {
            query: "offsite".to_owned(),
        }),
    );
    check("demo_daily_driver shortcuts help", {
        let mut v = PiluzViewState::demo_daily_driver();
        v.open_shortcuts_help();
        v.shared.available_update = Some(UpdateNotice {
            version: "0.2.0".to_owned(),
            notes_url: None,
            install: UpdateInstall::Manual,
        });
        v
    });
}

#[test]
fn italian_states_pass_the_audit() {
    assert_translated_states("it");
}

#[test]
fn portuguese_states_pass_the_audit() {
    assert_translated_states("pt");
}

#[test]
fn spanish_states_pass_the_audit() {
    assert_translated_states("es");
}

#[test]
fn mounted_virtual_rows_cover_every_message() {
    let mut rt = runtime(PiluzViewState::demo_daily_driver());
    let ids: Vec<u64> = rt
        .state
        .conversation
        .messages
        .iter()
        .map(|m| m.id.0)
        .collect();
    let mut seen = std::collections::BTreeSet::new();
    let Some((x, y)) = rt.find("messages") else {
        panic!("message list mounted");
    };
    rt.pointer_move(x, y);
    frames(&mut rt, 1);
    for _ in 0..60 {
        for id in &ids {
            if rt.find(&format!("m{id}")).is_some() {
                seen.insert(*id);
            }
        }
        if rt.find("older").is_some() {
            break;
        }
        rt.wheel(x, y, 240.0);
        frames(&mut rt, 3);
    }
    assert_eq!(
        seen.into_iter().collect::<Vec<_>>(),
        ids,
        "scrolling mounts every row for the audit"
    );
}

// Keyboard operation.

fn press(rt: &mut Runtime<PiluzViewState>, key: Key) {
    rt.key(KeyEvent::from(key));
    frames(rt, 1);
}

fn press_shift_tab(rt: &mut Runtime<PiluzViewState>) {
    rt.key(KeyEvent {
        key: Key::Tab,
        mods: Mods {
            shift: true,
            ..Mods::default()
        },
    });
    frames(rt, 1);
}

/// The key path of the focused element, or an empty string.
pub(crate) fn focused(rt: &Runtime<PiluzViewState>) -> String {
    rt.elements()
        .into_iter()
        .find(|e| e.focused && !e.exiting)
        .map(|e| e.path)
        .unwrap_or_default()
}

/// Presses Tab until the element whose key path ends with `key` has focus.
pub(crate) fn tab_to(rt: &mut Runtime<PiluzViewState>, key: &str) -> bool {
    for _ in 0..200 {
        if focused(rt).ends_with(key) {
            return true;
        }
        press(rt, Key::Tab);
    }
    false
}

#[test]
fn tab_and_shift_tab_walk_the_login_form() {
    let mut rt = runtime(login_open());
    assert!(
        tab_to(&mut rt, "server-url/input-box/input"),
        "{}",
        focused(&rt)
    );
    press(&mut rt, Key::Tab);
    assert!(focused(&rt).ends_with("check-server"), "{}", focused(&rt));
    press(&mut rt, Key::Tab);
    assert!(focused(&rt).ends_with("email/input"), "{}", focused(&rt));
    press(&mut rt, Key::Tab);
    assert!(focused(&rt).ends_with("api-key/input"), "{}", focused(&rt));
    press(&mut rt, Key::Tab);
    assert!(focused(&rt).ends_with("sign-in"), "{}", focused(&rt));
    press_shift_tab(&mut rt);
    assert!(focused(&rt).ends_with("api-key/input"), "{}", focused(&rt));

    // Space presses the focused Sign in button: the blank form explains what is missing.
    assert!(tab_to(&mut rt, "sign-in"));
    press(&mut rt, Key::Text(" ".to_owned()));
    assert!(rt.state.login.error.is_some());
    assert!(crate::intent::test_support::last_login(&rt.state).is_none());

    // Return on the focused Check server button queues the check.
    rt.state.login.realm_url = TextEdit::new("https://chat.example.org");
    frames(&mut rt, 1);
    assert!(tab_to(&mut rt, "check-server"));
    press(&mut rt, Key::Enter);
    assert_eq!(
        crate::intent::test_support::last_sso_check(&rt.state)
            .as_ref()
            .map(|c| c.realm_url.as_str()),
        Some("https://chat.example.org")
    );
}

#[test]
fn keyboard_operates_the_sso_buttons() {
    let mut rt = runtime(PiluzViewState::demo_login_sso());
    assert!(tab_to(&mut rt, "zulip-sso-opt-in"), "{}", focused(&rt));
    press(&mut rt, Key::Enter);
    assert_eq!(
        crate::intent::test_support::last_url_scheme_action(&rt.state),
        Some(crate::UrlSchemeAction::OptInZulipSso)
    );
    rt.state.shared.zulip_scheme.opted_in = true;
    frames(&mut rt, 1);
    assert!(tab_to(&mut rt, "sso-method-3"), "{}", focused(&rt));
    press(&mut rt, Key::Text(" ".to_owned()));
    assert_eq!(rt.state.login.sso_in_progress.as_deref(), Some("SAML SSO"));
    assert!(tab_to(&mut rt, "sso-cancel"), "{}", focused(&rt));
    press(&mut rt, Key::Enter);
    assert!(crate::intent::test_support::has_sso_cancel(&rt.state));
    assert!(rt.state.login.sso_in_progress.is_none());
}

#[test]
fn keyboard_operates_the_switcher_and_sidebar() {
    let mut rt = runtime(PiluzViewState::demo_daily_driver());
    assert!(tab_to(&mut rt, "org-switcher-trigger"), "{}", focused(&rt));
    press(&mut rt, Key::Enter);
    frames(&mut rt, 2);
    assert!(
        focused(&rt).ends_with("org-switcher-org-demo"),
        "{}",
        focused(&rt)
    );
    press(&mut rt, Key::Down);
    press(&mut rt, Key::Enter);
    assert!(matches!(
        crate::intent::test_support::drain_ui_actions(&mut rt.state).pop(),
        Some(zmodel::UiAction::SelectAccount(id)) if id.0 == "labs"
    ));
    assert!(!rt.state.is_org_switcher_open());
    frames(&mut rt, 2);
    assert!(
        focused(&rt).ends_with("org-switcher-trigger"),
        "{}",
        focused(&rt)
    );

    assert!(tab_to(&mut rt, "view-inbox"), "{}", focused(&rt));
    press(&mut rt, Key::Text(" ".to_owned()));
    assert_eq!(
        crate::intent::test_support::drain_ui_actions(&mut rt.state).pop(),
        Some(zmodel::UiAction::OpenView(ActiveView::Inbox {
            selected: None
        }))
    );

    assert!(
        tab_to(&mut rt, "channel-9/header/toggle"),
        "{}",
        focused(&rt)
    );
    press(&mut rt, Key::Enter);
    let demo = zmodel::AccountId("demo".to_owned());
    assert!(rt.state.is_channel_collapsed(&demo, zmodel::ChannelId(9)));
}

#[test]
fn keyboard_operates_the_composer_and_message_actions() {
    let mut rt = runtime(PiluzViewState::demo_write());
    rt.state.composer.autocomplete = None;
    frames(&mut rt, 1);
    assert!(
        tab_to(&mut rt, "composer/controls/emoji"),
        "{}",
        focused(&rt)
    );
    press(&mut rt, Key::Text(" ".to_owned()));
    assert!(rt.state.emoji_picker.is_some());
    press(&mut rt, Key::Escape);
    assert!(rt.state.emoji_picker.is_none());

    assert!(
        tab_to(&mut rt, "m107/meta/actions/star"),
        "{}",
        focused(&rt)
    );
    press(&mut rt, Key::Enter);
    assert_eq!(
        crate::intent::test_support::drain_ui_actions(&mut rt.state).pop(),
        Some(zmodel::UiAction::ToggleStar(MessageId(107)))
    );
    press(&mut rt, Key::Tab);
    assert!(
        focused(&rt).ends_with("m107/meta/actions/react"),
        "{}",
        focused(&rt)
    );
    press_shift_tab(&mut rt);
    assert!(
        focused(&rt).ends_with("m107/meta/actions/star"),
        "{}",
        focused(&rt)
    );
}

#[test]
fn keyboard_toggles_a_todo_task() {
    let mut rt = runtime(PiluzViewState::demo_rich());
    assert!(tab_to(&mut rt, "task-1"), "{}", focused(&rt));
    press(&mut rt, Key::Text(" ".to_owned()));
    assert!(matches!(
        crate::intent::test_support::drain_ui_actions(&mut rt.state).pop(),
        Some(zmodel::UiAction::TodoToggleTask { .. })
    ));
}

#[test]
fn keyboard_opens_a_message_image() {
    // Message 103's second block is the screenshot image.
    const IMAGE: &str = "m103/body/b1";
    let mut rt = runtime(PiluzViewState::demo_rich());
    // The message list is virtual: scroll until the image's row is mounted.
    let Some((x, y)) = rt.find("messages") else {
        panic!("message list mounted");
    };
    rt.pointer_move(x, y);
    for _ in 0..60 {
        if rt.find(IMAGE).is_some() {
            break;
        }
        rt.wheel(x, y, 240.0);
        frames(&mut rt, 3);
    }
    let image = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.path.ends_with(IMAGE))
        .unwrap_or_else(|| panic!("the image row mounted"));
    assert_eq!(image.role, "link");
    assert!(image.focusable, "a pressable image is a Tab stop");
    assert!(tab_to(&mut rt, IMAGE), "{}", focused(&rt));
    assert!(crate::intent::test_support::open_urls(&rt.state).is_empty());
    press(&mut rt, Key::Enter);
    assert!(
        crate::intent::test_support::open_urls(&rt.state)
            .iter()
            .any(|u| u.ends_with("/user_uploads/2/ab/screenshot.png")),
        "{:?}",
        crate::intent::test_support::open_urls(&rt.state)
    );
}

/// Message 103's first block, a spoiler whose header holds only spaces. Non-breaking ones,
/// because `zrender` drops a paragraph of plain spaces.
fn blank_spoiler_header() -> PiluzViewState {
    let mut app = crate::demo_app_state();
    let html = concat!(
        "<div class=\"spoiler-block\"><div class=\"spoiler-header\">\n<p>&nbsp; &nbsp;</p>\n</div>",
        "<div class=\"spoiler-content\" aria-hidden=\"true\">\n<p>Hidden.</p>\n</div></div>",
    );
    let Some(m) = app.accounts[0].messages.get_mut(MessageId(103)) else {
        panic!("demo message 103");
    };
    m.body = std::sync::Arc::new(zrender::parse_zulip_html(html, crate::DEMO_REALM));
    PiluzViewState::from_app_state(&app)
}

fn spoiler_name(v: PiluzViewState) -> String {
    const HEADER: &str = "m103/body/b0/header";
    let mut rt = runtime(v);
    let Some((x, y)) = rt.find("messages") else {
        panic!("message list mounted");
    };
    rt.pointer_move(x, y);
    for _ in 0..60 {
        if rt.find(HEADER).is_some() {
            break;
        }
        rt.wheel(x, y, 240.0);
        frames(&mut rt, 3);
    }
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.path.ends_with(HEADER))
        .and_then(|e| e.label)
        .unwrap_or_else(|| panic!("the spoiler header mounted"))
}

#[test]
fn a_blank_spoiler_header_reads_spoiler() {
    assert_eq!(spoiler_name(blank_spoiler_header()), "Spoiler");
    assert_clean("blank spoiler header", blank_spoiler_header());
}

#[test]
fn audit_is_clean_with_an_image_open() {
    for locale in ["en", "es", "it", "pt"] {
        for loaded in [true, false] {
            let mut v = PiluzViewState::demo_rich();
            v.set_locale(locale);
            if loaded {
                v.insert_media("u".to_owned(), rune::Pixels::from_rgba(1, 1, vec![0; 4]), 0);
            }
            v.open_overlay(crate::overlay::ActiveOverlay::ImageViewer(
                crate::overlay::ImageViewerState {
                    preview: "u".to_owned(),
                    full: "u".to_owned(),
                    alt: "photo.png".to_owned(),
                    dimensions: Some((800, 600)),
                },
            ));
            let rt = runtime(v);
            let issues = audit(&rt);
            assert!(issues.is_empty(), "{locale} {loaded}: {issues:?}");
        }
    }
}

#[test]
fn expressive_themes_pass_the_audit_and_toggle_theme_chrome() {
    let default_rt = runtime(PiluzViewState::demo_daily_driver());
    assert!(
        !default_rt
            .elements()
            .iter()
            .any(|e| !e.exiting && e.path.ends_with("theme-prism-rim")),
        "Default theme should not render the top prism rim"
    );

    for (mode, preset) in [
        (crate::ThemeMode::Dark, crate::ThemePreset::Iris),
        (crate::ThemeMode::Light, crate::ThemePreset::Paper),
    ] {
        let mut v = PiluzViewState::demo_daily_driver();
        v.shared.prefs.theme_mode = mode;
        v.shared.prefs.theme_preset = preset;
        v.shared.prefs.background = crate::BackgroundStyle::Mesh;
        v.shared.prefs.background_strength = crate::BackgroundStrength::Balanced;
        let rt = runtime(v.clone());
        let expected = crate::theme::palette(preset, mode == crate::ThemeMode::Dark);
        assert!(
            rt.elements()
                .iter()
                .any(|e| !e.exiting && e.path.ends_with("theme-prism-rim")),
            "{preset:?}/{mode:?} should render the top prism rim"
        );
        let active_topic = rt
            .elements()
            .into_iter()
            .find(|e| !e.exiting && e.path.ends_with("topic-0"));
        assert_eq!(
            active_topic.as_ref().and_then(|e| e.border_color),
            Some(expected.accent),
            "{preset:?}/{mode:?} active sidebar topic should carry the accent bar"
        );
        assert_clean(&format!("expressive {preset:?}/{mode:?}"), v);
    }
}

#[test]
fn preset_avatar_pickers_pass_a11y_audit() {
    let app = crate::demo_channels_app_state();
    let account = app.accounts[0].id.clone();
    for mode in [crate::ThemeMode::Dark, crate::ThemeMode::Light] {
        let mut own = PiluzViewState::from_app_state(&app);
        own.shared.prefs.theme_mode = mode;
        own.shared.prefs.set_default_avatar(
            &account,
            Some(crate::PresetAvatar {
                character: crate::AvatarCharacter::Robot,
                color: crate::AvatarColor::Teal,
                shape: crate::AvatarShape::RoundedSquare,
            }),
        );
        own.open_overlay(crate::overlay::ActiveOverlay::OwnStatus);
        own.avatar_picker_open = true;
        assert_clean(&format!("own-status avatar picker {mode:?}"), own);

        let mut settings = PiluzViewState::from_app_state(&app);
        settings.shared.prefs.theme_mode = mode;
        settings.shared.prefs.set_default_avatar(
            &account,
            Some(crate::PresetAvatar {
                character: crate::AvatarCharacter::Astronaut,
                color: crate::AvatarColor::Berry,
                shape: crate::AvatarShape::Circle,
            }),
        );
        settings.open_settings();
        assert_clean(&format!("settings avatar picker {mode:?}"), settings);
    }
}
