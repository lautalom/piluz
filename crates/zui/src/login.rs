//! The add-Organization form: server URL, email, and API key.

use rune::{Align, Autofill, El, TextEdit, col, el, row, text, text_input};

use crate::state::{HasViewState, LoginFormState, PiluzViewState};
use crate::theme::{BODY, HEADING, Palette, SMALL, TITLE};

/// Validates the form and queues the login for `app`.
fn submit<S: HasViewState>(s: &mut S) {
    let login = &mut s.view_state_mut().login;
    if login.submitting {
        return;
    }
    match login.submission() {
        Some(sub) => {
            login.error = None;
            login.submitting = true;
            s.view_state_mut().pending_login = Some(sub);
        }
        None => {
            login.error = Some("Fill in the server URL, email, and API key.".to_owned());
        }
    }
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
    let input = text_input(edit, BODY)
        .autofill(autofill)
        .key("input")
        .single_line()
        .label(label)
        .placeholder(placeholder, p.text_faint)
        .color(p.text)
        .w_full()
        .h(34.0)
        .px(10.0)
        .align_y(Align::Center)
        .radius(6.0)
        .fill(p.window)
        .border(1.0, p.hairline)
        .on_edit(move |s: &mut S| bind(&mut s.view_state_mut().login))
        .on_submit(|s: &mut S, _tx| submit(s));
    // The API key's `TextEdit` is already secure; marking the field too keeps it masked even
    // if a caller swaps in a plain edit.
    let input = if edit.is_secure() || autofill == Autofill::CurrentPassword {
        input.secure()
    } else {
        input
    };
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

fn button(p: &Palette, key: &'static str, label: &'static str, primary: bool) -> El {
    el().key(key)
        .role("button")
        .label(label)
        .h(34.0)
        .px(16.0)
        .radius(6.0)
        .center()
        .fill(if primary { p.accent } else { p.raised })
        .border(1.0, if primary { p.accent } else { p.hairline })
        .child(
            text(label)
                .key("text")
                .font(HEADING)
                .color(if primary { p.accent_text } else { p.text })
                .a11y_hidden(),
        )
}

/// The login panel, centred in the area right of the Organization rail.
pub(crate) fn login_view<S: HasViewState>(p: &Palette, view: &PiluzViewState) -> El {
    let login = &view.login;
    let can_cancel = !view.organizations.is_empty();
    let error = login.error.as_ref().map(|msg| {
        row()
            .key("error")
            .role("alert")
            .label(msg.clone())
            .w_full()
            .px(10.0)
            .py(8.0)
            .radius(6.0)
            .fill(p.danger.alpha(0.15))
            .border(1.0, p.danger)
            .child(
                text(msg.clone())
                    .key("text")
                    .font(SMALL)
                    .color(p.text)
                    .w_full()
                    .wrap()
                    .a11y_hidden(),
            )
    });
    let api_key = field::<S>(
        p,
        "api-key",
        "API key",
        "Personal API key",
        &login.api_key,
        Autofill::CurrentPassword,
        |l| &mut l.api_key,
    );
    let sign_in_label = if login.submitting {
        "Signing in…"
    } else {
        "Sign in"
    };
    let sign_in = button(p, "sign-in", sign_in_label, true)
        .disabled(login.submitting)
        .on_press(|s: &mut S| submit(s));
    let cancel = can_cancel.then(|| {
        button(p, "cancel", "Cancel", false).on_press(|s: &mut S| {
            let login = &mut s.view_state_mut().login;
            login.open = false;
            login.error = None;
        })
    });

    let card = col()
        .key("login-card")
        .role("dialog")
        .label("Add an Organization")
        .w(380.0)
        .gap(14.0)
        .padding(24.0)
        .radius(12.0)
        .fill(p.sidebar)
        .border(1.0, p.hairline)
        .child(
            col()
                .key("intro")
                .gap(4.0)
                .child(
                    text("Add an Organization")
                        .key("title")
                        .font(TITLE)
                        .color(p.text),
                )
                .child(
                    text("Sign in with your Zulip email and API key (Settings › Account & privacy › API key).")
                        .key("hint")
                        .font(SMALL)
                        .color(p.text_muted)
                        .w_full()
                        .wrap(),
                ),
        )
        .children(error)
        .child(
            field::<S>(
                p,
                "server-url",
                "Server URL",
                "https://chat.example.com",
                &login.realm_url,
                Autofill::Url,
                |l| &mut l.realm_url,
            ),
        )
        .child(
            field::<S>(
                p,
                "email",
                "Email",
                "you@example.com",
                &login.email,
                Autofill::Email,
                |l| &mut l.email,
            ),
        )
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
        .center()
        .fill(p.content)
        .child(card)
}
