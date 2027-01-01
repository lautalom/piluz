//! The add-Organization form: server URL, browser sign-in, and the email and API key fields.
//!
//! "Check server" asks `app` for the server's browser sign-in methods. Browser sign-in returns
//! through a `zulip://` link, so its buttons stay disabled until the user lets Piluz handle
//! those links; Piluz never claims the scheme on its own. Until then the section reads as two
//! steps: allow the links, then sign in.

use rune::{Align, Autofill, El, TextEdit, Tx, col, el, icon, row, text, text_input};

use crate::brand;
use crate::i18n::{Tr, t};
use crate::icons::{INFO, LOCK};
use crate::intent::{HostIntent, SsoIntent};
use crate::settings::settings_button;
use crate::sso_icons::sso_icon;
use crate::state::{
    HasViewState, LoginFormState, PendingSsoCheck, PendingSsoStart, PiluzViewState,
    UrlSchemeAction, has_web_scheme, normalize_server_url,
};
use crate::theme::{BODY, HEADING, Palette, SMALL, TITLE};

/// Whether a sign-in, a browser sign-in, or a server check is in flight. Only one of them may
/// run at a time.
fn busy(login: &LoginFormState) -> bool {
    login.submitting || login.sso_in_progress.is_some() || login.sso_checking
}

/// Validates the form and queues the login for `app`.
pub(crate) fn submit<S: HasViewState>(s: &mut S) {
    let v = s.view_state_mut();
    let tr = v.tr();
    let login = &mut v.login;
    if busy(login) {
        return;
    }
    match login.submission() {
        Some(sub) => {
            login.error = None;
            login.submitting = true;
            v.push_intent(HostIntent::Login(sub));
        }
        None => {
            login.error = Some(t!(tr, "login.missing_fields").to_owned());
        }
    }
}

/// Queues a sign-in method check for the trimmed server URL, or explains that it is blank.
fn check_server<S: HasViewState>(s: &mut S) {
    let v = s.view_state_mut();
    let tr = v.tr();
    let login = &mut v.login;
    if busy(login) {
        return;
    }
    let realm_url = login.realm_url.text.trim().to_owned();
    if realm_url.is_empty() {
        login.sso_error = Some(t!(tr, "login.missing_url").to_owned());
        return;
    }
    login.sso_error = None;
    login.sso_info_open = false;
    login.sso_focus_methods = None;
    login.sso_methods.clear();
    login.sso_checked_url = Some(normalize_server_url(&realm_url));
    login.sso_checking = true;
    v.push_intent(HostIntent::Sso(SsoIntent::Check(PendingSsoCheck {
        realm_url,
    })));
}

/// Whether the browser sign-in buttons are off: the `zulip://` handler is not allowed,
/// something else is in flight, or the methods belong to a server other than the one the URL
/// field names now.
fn sso_methods_disabled(login: &LoginFormState, scheme_opted_in: bool) -> bool {
    !scheme_opted_in || busy(login) || !login.sso_methods_current()
}

/// Queues the browser sign-in for method `index` of the server the URL field names, when
/// [`sso_methods_disabled`] allows it.
pub(crate) fn start_sso<S: HasViewState>(s: &mut S, index: usize) {
    let v = s.view_state_mut();
    let opted_in = v.shared.zulip_scheme.opted_in;
    let login = &mut v.login;
    if sso_methods_disabled(login, opted_in) {
        return;
    }
    let Some(method) = login.sso_methods.get(index) else {
        return;
    };
    let start = PendingSsoStart {
        realm_url: login.realm_url.text.trim().to_owned(),
        method_name: method.name.clone(),
        login_url: method.login_url.clone(),
    };
    login.sso_in_progress = Some(method.display_name.clone());
    login.sso_error = None;
    v.push_intent(HostIntent::Sso(SsoIntent::Start(start)));
}

fn cancel_sso<S: HasViewState>(s: &mut S) {
    let v = s.view_state_mut();
    if v.login.sso_in_progress.take().is_some() {
        v.push_intent(HostIntent::Sso(SsoIntent::Cancel));
    }
}

/// A form field's text, without the box around it.
fn field_input<S: HasViewState>(
    p: &Palette,
    key: &'static str,
    label: &'static str,
    placeholder: &'static str,
    edit: &TextEdit,
    autofill: Autofill,
    bind: fn(&mut LoginFormState) -> &mut TextEdit,
) -> El {
    let input = text_input(edit, BODY)
        .autofill(autofill)
        .key("input")
        .single_line()
        .label(label)
        .placeholder(placeholder, p.text_faint)
        .color(p.text)
        .px(10.0)
        .align_y(Align::Center)
        .on_edit(move |s: &mut S| bind(&mut s.view_state_mut().login))
        .on_submit(move |s: &mut S, _tx| {
            // Return in the server URL with no credentials typed checks the server first.
            let login = &s.view_state_mut().login;
            let blank = login.email.text.trim().is_empty() && login.api_key.text.trim().is_empty();
            if key == "server-url" && blank {
                check_server(s);
            } else {
                submit(s);
            }
        });
    // The API key's `TextEdit` is already secure; marking the field too keeps it masked even
    // if a caller swaps in a plain edit.
    if edit.is_secure() || autofill == Autofill::CurrentPassword {
        input.secure()
    } else {
        input
    }
}

/// The box a field's text sits in.
fn field_box(p: &Palette, inner: El) -> El {
    inner.w_full().h(34.0).radius(6.0).fill(p.window)
}

/// `input` under its label.
fn labeled(p: &Palette, key: &'static str, label: &'static str, input: El) -> El {
    col()
        .key(key)
        .w_full()
        .gap(4.0)
        .child(
            text(label)
                .key("label")
                .font(SMALL)
                .color(p.text_muted)
                .a11y_hidden(),
        )
        .child(input)
}

fn field<S: HasViewState>(
    p: &Palette,
    key: &'static str,
    label: &'static str,
    placeholder: &'static str,
    edit: &TextEdit,
    autofill: Autofill,
    bind: fn(&mut LoginFormState) -> &mut TextEdit,
) -> El {
    let input = field_input::<S>(p, key, label, placeholder, edit, autofill, bind);
    labeled(p, key, label, field_box(p, input))
}

/// The server URL field. A grey `https://` stands in front of the text until the text brings a
/// scheme of its own, as a pasted URL does. A click on it goes to the text behind it.
fn server_url_field<S: HasViewState>(p: &Palette, tr: Tr, edit: &TextEdit) -> El {
    let (key, label) = ("server-url", t!(tr, "login.server_url"));
    let input = field_input::<S>(
        p,
        key,
        label,
        "chat.example.com",
        edit,
        Autofill::Url,
        |l| &mut l.realm_url,
    );
    let prefix = (!has_web_scheme(&edit.text)).then(|| {
        row()
            .key("https-prefix")
            .h_full()
            .shrink_by(0.0)
            .px(10.0)
            .center_y()
            .fill(p.raised)
            .border_sides([0.0, 1.0, 0.0, 0.0], p.hairline)
            .a11y_hidden()
            .focusable(false)
            .preserve_focus_on_press(true)
            .on_press(|_: &mut S, tx: &mut Tx| tx.focus_in("server-url", "input", false))
            .child(
                text("https://")
                    .key("text")
                    .font(BODY)
                    .color(p.text_muted)
                    .a11y_hidden(),
            )
    });
    let boxed = field_box(p, row().key("input-box"))
        .clip_rounded(6.0)
        .children(prefix)
        .child(input.grow(1.0).min_w(0.0).h_full());
    labeled(p, key, label, boxed)
}

/// A form button. `a11y` is its accessible name and starts with the visible `label`.
fn button(p: &Palette, key: impl Into<String>, label: &str, a11y: &str, primary: bool) -> El {
    icon_button(p, key, None, label, a11y, primary)
}

/// [`button`] with `leading` in front of its text.
fn icon_button(
    p: &Palette,
    key: impl Into<String>,
    leading: Option<El>,
    label: &str,
    a11y: &str,
    primary: bool,
) -> El {
    el().key(key.into())
        .role("button")
        .label(a11y.to_owned())
        .h(34.0)
        .min_w(34.0)
        .px(16.0)
        .radius(6.0)
        .center()
        .gap(8.0)
        .fill(if primary { p.accent } else { p.raised })
        .hover(if primary { p.mention_text } else { p.hairline })
        .children(leading)
        .child(
            text(label.to_owned())
                .key("text")
                .font(HEADING)
                .color(if primary { p.accent_text } else { p.text })
                .a11y_hidden(),
        )
}

/// A message box: an error (`role="alert"`) or a notice (`role="note"`).
fn message_box(p: &Palette, key: &'static str, msg: &str, alert: bool) -> El {
    let (fill, border) = if alert {
        (p.danger.alpha(0.15), p.danger)
    } else {
        (p.raised, rune::Color::TRANSPARENT)
    };
    row()
        .key(key)
        .role(if alert { "alert" } else { "note" })
        .label(msg.to_owned())
        .w_full()
        .px(10.0)
        .py(8.0)
        .radius(6.0)
        .fill(fill)
        .border(1.0, border)
        .child(
            text(msg.to_owned())
                .key("text")
                .font(SMALL)
                .color(p.text)
                .w_full()
                .wrap()
                .a11y_hidden(),
        )
}

/// Whether the Step 1 explanation of `zulip://` links is on screen, so Escape can close it.
fn info_shown(v: &PiluzViewState) -> bool {
    let login = &v.login;
    login.open
        && login.sso_info_open
        && !v.shared.zulip_scheme.opted_in
        && !login.sso_methods.is_empty()
        && login.sso_methods_current()
}

/// Closes the explanation of `zulip://` links and goes back to its button, if it is shown.
pub(crate) fn close_info(v: &mut PiluzViewState, tx: &mut Tx) -> bool {
    if !info_shown(v) {
        return false;
    }
    v.login.sso_info_open = false;
    tx.focus("zulip-sso-info", tx.by_keys());
    true
}

/// The explanation the info button discloses.
fn scheme_info(p: &Palette, tr: Tr) -> El {
    let line = |key: &'static str, line: &'static str| {
        text(line)
            .key(key)
            .font(SMALL)
            .color(p.text)
            .w_full()
            .wrap()
    };
    col()
        .key("zulip-sso-info-panel")
        .role("group")
        .label(t!(tr, "login.sso_info_label"))
        .w_full()
        .gap(6.0)
        .px(10.0)
        .py(8.0)
        .radius(6.0)
        .fill(p.window)
        .child(line("what", t!(tr, "login.sso_info_what")))
        .child(line("only", t!(tr, "login.sso_info_only")))
        .child(line("restore", t!(tr, "login.sso_info_restore")))
}

/// Step 1: the card that asks for `zulip://` links, which every method below waits for.
fn opt_in_step<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let info_open = v.login.sso_info_open;
    let mut notice = t!(tr, "login.sso_scheme_notice").to_owned();
    if v.shared.zulip_scheme.owned_by_other {
        notice.push(' ');
        notice.push_str(t!(tr, "login.sso_scheme_owned"));
    }
    let badge = row()
        .key("badge")
        .px(8.0)
        .py(2.0)
        .radius(6.0)
        .fill(p.accent)
        .child(
            text(t!(tr, "login.sso_step_required"))
                .key("text")
                .font(SMALL)
                .color(p.accent_text)
                .wrap(),
        );
    let info_label = t!(tr, "login.sso_info_label");
    let info = el()
        .key("zulip-sso-info")
        .role("button")
        .label(info_label)
        .help(info_label)
        .expanded(info_open)
        .w(28.0)
        .h(28.0)
        .shrink_by(0.0)
        .radius(6.0)
        .center()
        .hover(p.hairline)
        .child(icon(&INFO, 16.0).key("icon").color(p.text).a11y_hidden())
        .on_press(|s: &mut S| {
            let login = &mut s.view_state_mut().login;
            login.sso_info_open = !login.sso_info_open;
        });
    col()
        .key("zulip-scheme")
        .w_full()
        .gap(8.0)
        .padding(12.0)
        .radius(8.0)
        .fill(p.raised)
        .border(2.0, p.accent)
        .child(
            row()
                .key("step")
                .w_full()
                .gap(8.0)
                .center_y()
                .child(badge.min_w(0.0))
                .child(el().key("space").grow(1.0))
                .child(info),
        )
        .child(
            text(t!(tr, "login.sso_opt_in_title"))
                .key("opt-in-title")
                .role("heading")
                .font(HEADING)
                .color(p.text)
                .w_full()
                .wrap(),
        )
        .child(
            text(notice)
                .key("notice")
                .font(SMALL)
                .color(p.text_muted)
                .w_full()
                .wrap(),
        )
        .children(info_open.then(|| scheme_info(p, tr)))
        .child(
            button(
                p,
                "zulip-sso-opt-in",
                t!(tr, "login.sso_opt_in"),
                t!(tr, "login.sso_opt_in"),
                true,
            )
            .w_full()
            .on_press(|s: &mut S, tx: &mut Tx| {
                let v = s.view_state_mut();
                v.login.sso_focus_methods = Some(tx.by_keys());
                v.push_intent(HostIntent::UrlScheme(UrlSchemeAction::OptInZulipSso));
            }),
        )
}

/// The browser sign-in section: the `zulip://` opt-in or restore control, one button per
/// method, and the waiting message with its Cancel button. Before the opt-in the control is
/// Step 1 and the methods are Step 2, locked.
fn sso_section<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> Option<El> {
    let tr = v.tr();
    let login = &v.login;
    let zulip_scheme = &v.shared.zulip_scheme;
    if login.sso_methods.is_empty() || !login.sso_methods_current() {
        return None;
    }
    let scheme = if zulip_scheme.opted_in {
        row()
            .key("zulip-scheme-ready")
            .w_full()
            .gap(8.0)
            .center_y()
            // Mounts when the links become allowed: after Step 1, focus moves on to Step 2.
            .on_mount(|s: &mut S, tx: &mut Tx| {
                if let Some(ring) = s.view_state_mut().login.sso_focus_methods.take() {
                    tx.focus("sso-method-0", ring);
                }
            })
            .child(
                text(t!(tr, "login.sso_scheme_ready"))
                    .key("text")
                    .font(SMALL)
                    .color(p.text_muted)
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap(),
            )
            .child(
                button(
                    p,
                    "zulip-sso-restore",
                    t!(tr, "login.sso_restore"),
                    t!(tr, "login.sso_restore"),
                    false,
                )
                .disabled(login.sso_in_progress.is_some())
                .on_press(|s: &mut S| {
                    s.view_state_mut()
                        .push_intent(HostIntent::UrlScheme(UrlSchemeAction::RestoreZulipSso));
                }),
            )
    } else {
        opt_in_step::<S>(p, v)
    };
    let status = zulip_scheme
        .status
        .as_deref()
        .map(|msg| message_box(p, "zulip-scheme-status", msg, false).role("status"));
    let methods_disabled = sso_methods_disabled(login, zulip_scheme.opted_in);
    let gated = !zulip_scheme.opted_in;
    let heading = if gated {
        t!(tr, "login.sso_step_two")
    } else {
        t!(tr, "login.sso_title")
    };
    let title = text(heading)
        .key("title")
        .role("heading")
        .font(HEADING)
        .color(p.text)
        .w_full()
        .wrap();
    // Says why the methods are dimmed.
    let locked = gated.then(|| {
        row()
            .key("sso-locked")
            .w_full()
            .gap(6.0)
            .center_y()
            .child(
                icon(&LOCK, 16.0)
                    .key("icon")
                    .color(p.text)
                    .shrink_by(0.0)
                    .a11y_hidden(),
            )
            .child(
                text(t!(tr, "login.sso_locked"))
                    .key("text")
                    .font(SMALL)
                    .color(p.text)
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap(),
            )
    });
    let methods = login.sso_methods.iter().enumerate().map(|(i, m)| {
        let label = t!(tr, "login.sso_method", name = m.display_name);
        let mark = icon(sso_icon(m), 16.0)
            .key("icon")
            .color(p.text)
            .a11y_hidden();
        let button = icon_button(
            p,
            format!("sso-method-{i}"),
            Some(mark),
            &label,
            &label,
            false,
        )
        .w_full()
        .opacity(if methods_disabled { 0.5 } else { 1.0 })
        .disabled(methods_disabled)
        .on_press(move |s: &mut S| start_sso(s, i));
        if gated {
            button.help(t!(tr, "login.sso_locked"))
        } else {
            button
        }
    });
    let waiting = login.sso_in_progress.as_deref().map(|name| {
        row()
            .key("sso-waiting")
            .w_full()
            .gap(8.0)
            .center_y()
            .child(
                text(t!(tr, "login.sso_waiting", name = name))
                    .key("text")
                    .role("status")
                    .font(SMALL)
                    .color(p.text)
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap(),
            )
            .child(
                button(
                    p,
                    "sso-cancel",
                    t!(tr, "login.cancel"),
                    t!(tr, "login.sso_cancel"),
                    false,
                )
                .on_press(|s: &mut S| cancel_sso(s)),
            )
    });
    Some(
        col()
            .key("sso")
            .role("group")
            .label(t!(tr, "login.sso_title"))
            .w_full()
            .gap(6.0)
            // While gated, Step 1 comes first and the title names Step 2 under it.
            .children(
                if gated {
                    [Some(scheme), status, Some(title), locked]
                } else {
                    [Some(title), Some(scheme), status, None]
                }
                .into_iter()
                .flatten(),
            )
            .child(col().key("methods").w_full().gap(6.0).children(methods))
            .children(waiting),
    )
}

/// The login panel, centred in the window, with Settings at its top corner.
pub(crate) fn login_view<S: HasViewState>(p: &Palette, view: &PiluzViewState) -> El {
    let tr = view.tr();
    let login = &view.login;
    let can_cancel = !view.organizations.is_empty();
    let title = if login.reauth {
        t!(tr, "login.sign_in")
    } else {
        t!(tr, "login.title")
    };
    let error = login
        .error
        .as_deref()
        .map(|msg| message_box(p, "error", msg, true));
    let sso_error = login
        .sso_error
        .as_deref()
        .map(|msg| message_box(p, "sso-error", msg, true));
    let api_key = field::<S>(
        p,
        "api-key",
        t!(tr, "login.api_key"),
        t!(tr, "login.api_key_placeholder"),
        &login.api_key,
        Autofill::CurrentPassword,
        |l| &mut l.api_key,
    );
    let sign_in_label = if login.submitting {
        t!(tr, "login.signing_in")
    } else {
        t!(tr, "login.sign_in")
    };
    let sso = sso_section::<S>(p, view);
    let has_sso = sso.is_some();
    // While the `zulip://` opt-in is asked for, it is the only accented button.
    let sign_in_primary = !has_sso || view.shared.zulip_scheme.opted_in;
    let sign_in = button(p, "sign-in", sign_in_label, sign_in_label, sign_in_primary)
        .disabled(busy(login))
        .on_press(|s: &mut S| submit(s));
    let cancel = can_cancel.then(|| {
        button(
            p,
            "cancel",
            t!(tr, "login.cancel"),
            t!(tr, "login.cancel"),
            false,
        )
        .on_press(|s: &mut S| s.view_state_mut().close_login())
    });
    let check_label = if login.sso_checking {
        t!(tr, "login.checking_server")
    } else {
        t!(tr, "login.check_server")
    };
    let check = button(p, "check-server", check_label, check_label, false)
        .disabled(busy(login))
        .on_press(|s: &mut S| check_server(s));
    let api_key_title = has_sso.then(|| {
        text(t!(tr, "login.api_key_title"))
            .key("api-key-title")
            .role("heading")
            .font(HEADING)
            .color(p.text)
    });

    // Widen and tighten the card when browser SSO is shown so it fits at 1024x680 without
    // clipping; `login-scroll` still handles shorter windows or longer method lists.
    let card = col()
        .key("login-card")
        .role("dialog")
        .label(title)
        .w_full()
        .max_w(if has_sso { 480.0 } else { 400.0 })
        .gap(if has_sso { 8.0 } else { 14.0 })
        .padding(if has_sso { 16.0 } else { 24.0 })
        .radius(12.0)
        .fill(p.sidebar)
        .border(1.0, p.hairline)
        .child(
            row()
                .key("intro")
                .gap(8.0)
                .center_y()
                .child(
                    icon(&brand::PILUZ_MARK, 24.0)
                        .key("mark")
                        .shrink_by(0.0)
                        .a11y_hidden(),
                )
                .child(
                    text(title)
                        .key("title")
                        .role("heading")
                        .font(TITLE)
                        .color(p.text)
                        .min_w(0.0)
                        .wrap(),
                ),
        )
        .children(error)
        .child(server_url_field::<S>(p, tr, &login.realm_url))
        .child(
            row()
                .key("server-actions")
                .w_full()
                .justify_end()
                .child(check),
        )
        .children(sso_error)
        .children(sso)
        .children(api_key_title)
        .child(field::<S>(
            p,
            "email",
            t!(tr, "login.email"),
            "you@example.com",
            &login.email,
            Autofill::Email,
            |l| &mut l.email,
        ))
        .child(api_key)
        .child(
            row()
                .key("actions")
                .w_full()
                .gap(8.0)
                .justify_end()
                .children(cancel)
                .child(sign_in),
        );

    col()
        .key("login")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .items_center()
        .fill(p.content)
        // Settings stays in reach before the first Organization is added.
        .child(
            row()
                .key("login-bar")
                .w_full()
                .shrink_by(0.0)
                .px(12.0)
                .pt(12.0)
                .justify_end()
                .child(settings_button::<S>(p, view)),
        )
        .child(
            // The box centres the card. A scroll container that centred it would clip the top of
            // a card taller than itself.
            col()
                .key("login-area")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .center()
                .child(
                    col()
                        .key("login-scroll")
                        .scroll(rune::ScrollSpec {
                            stick_bottom: false,
                        })
                        .w_full()
                        .max_h_full()
                        .items_center()
                        .px(16.0)
                        .py(if has_sso { 10.0 } else { 16.0 })
                        .child(card),
                ),
        )
}
