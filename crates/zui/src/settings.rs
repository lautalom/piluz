//! The Settings dialog, and the two buttons at the foot of the rail: one mutes notifications, the
//! other opens the dialog.
//!
//! What Piluz itself keeps, `app` saves in `settings.json`. A change is queued in
//! [`PiluzViewState::pending_settings`] for it.

use rune::{Color, Direction, El, Icon, ScrollSpec, col, el, icon, row, text};
use zmodel::UiAction;

use crate::channel_browser::dialog_header;
use crate::composer::{action_button, small_button};
use crate::i18n::{Tr, t};
use crate::shortcuts::layer_key;
use crate::state::{HasViewState, PiluzViewState, UrlSchemeAction};
use crate::theme::{BODY, Palette, SECTION, SMALL};
use crate::view::{push_action, update_button, update_notes_button};

/// A change to the settings Piluz keeps on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsChange {
    /// Whether desktop notifications are off.
    NotificationsMuted(bool),
    /// The catalog locale to draw in, or `None` to follow the system.
    Locale(Option<String>),
}

/// The translated locales with the name each language has for itself, in that order.
pub(crate) const LANGUAGES: &[(&str, &str)] = &[
    ("de", "Deutsch"),
    ("en", "English"),
    ("es", "Español"),
    ("fr", "Français"),
    ("it", "Italiano"),
    ("nl", "Nederlands"),
    ("pl", "Polski"),
    ("pt", "Português"),
    ("vi", "Tiếng Việt"),
    ("tr", "Türkçe"),
    ("el", "Ελληνικά"),
    ("ru", "Русский"),
    ("uk", "Українська"),
    ("he", "עברית"),
    ("ar", "العربية"),
    ("hi", "हिन्दी"),
    ("th", "ไทย"),
    ("ko", "한국어"),
    ("ja", "日本語"),
    ("zh-Hans", "中文（简体）"),
    ("zh-Hant", "中文（繁體）"),
];

static BELL: Icon = Icon {
    name: "piluz-bell",
    view: 20.0,
    body: r#"<path d="M10 3.25A4.5 4.5 0 0 1 14.5 7.75V10.75L16 13.5H4L5.5 10.75V7.75A4.5 4.5 0 0 1 10 3.25Z" stroke="currentColor" stroke-width="1.5" fill="none" stroke-linejoin="round"/><path d="M8.25 16A1.9 1.9 0 0 0 11.75 16" stroke="currentColor" stroke-width="1.5" fill="none" stroke-linecap="round"/>"#,
};

static BELL_OFF: Icon = Icon {
    name: "piluz-bell-off",
    view: 20.0,
    body: r#"<path d="M7.4 4.1A4.5 4.5 0 0 1 14.5 7.75V10.75L15.2 12M12.75 13.5H4L5.5 10.75V7.75Q5.5 7.2 5.65 6.7" stroke="currentColor" stroke-width="1.5" fill="none" stroke-linecap="round" stroke-linejoin="round"/><path d="M8.25 16A1.9 1.9 0 0 0 11.75 16M3.25 3.25L16.75 16.75" stroke="currentColor" stroke-width="1.5" fill="none" stroke-linecap="round"/>"#,
};

static SLIDERS: Icon = Icon {
    name: "piluz-sliders",
    view: 20.0,
    body: r#"<path d="M3 6H10.25M14.75 6H17M3 14H5.25M9.75 14H17" stroke="currentColor" stroke-width="1.5" fill="none" stroke-linecap="round"/><circle cx="12.5" cy="6" r="2.25" stroke="currentColor" stroke-width="1.5" fill="none"/><circle cx="7.5" cy="14" r="2.25" stroke="currentColor" stroke-width="1.5" fill="none"/>"#,
};

impl PiluzViewState {
    /// Turns desktop notifications off or on. The view shows it at once, and `app` saves it.
    fn mute_notifications(&mut self, muted: bool) {
        self.notifications_muted = muted;
        self.pending_settings
            .push(SettingsChange::NotificationsMuted(muted));
    }

    /// Picks the language of the views, or the system's with `None`. `app` applies it, as only it
    /// knows what the system's is.
    fn choose_locale(&mut self, locale: Option<&str>) {
        self.locale_choice = locale.map(str::to_owned);
        self.pending_settings
            .push(SettingsChange::Locale(self.locale_choice.clone()));
    }
}

/// A button with only a picture, which keeps its `size` however little room there is.
fn icon_button(
    p: &Palette,
    key: &'static str,
    label: &str,
    help: &str,
    picture: &'static Icon,
    ink: Color,
    size: (f32, f32),
) -> El {
    el().key(key)
        .role("button")
        .label(label.to_owned())
        .help(help.to_owned())
        .size(size.0, size.1)
        .shrink_by(0.0)
        .center()
        .hover(p.raised)
        .child(
            icon(picture, size.1.min(20.0))
                .key("icon")
                .color(ink)
                .a11y_hidden(),
        )
}

/// A bell that turns something quiet: crossed out and red while it is `muted`.
pub(crate) fn mute_button(
    p: &Palette,
    key: &'static str,
    label: &str,
    help: &str,
    muted: bool,
    size: (f32, f32),
) -> El {
    let (picture, ink) = if muted {
        (&BELL_OFF, p.text)
    } else {
        (&BELL, p.text_muted)
    };
    let button = icon_button(p, key, label, help, picture, ink, size).checked(muted);
    if muted {
        button.fill(p.danger.alpha(0.2)).border(1.0, p.danger)
    } else {
        button.border(1.0, p.hairline)
    }
}

/// The buttons at the foot of the rail.
pub(crate) fn rail_buttons<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> [El; 2] {
    const SIZE: (f32, f32) = (40.0, 40.0);
    let tr = v.tr();
    let muted = v.notifications_muted;
    let shown = if muted {
        t!(tr, "rail.unmute_notifications")
    } else {
        t!(tr, "rail.mute_notifications")
    };
    let mute = mute_button(p, "mute-notifications", shown, shown, muted, SIZE);
    let shown = t!(tr, "rail.settings");
    let ink = p.text_muted;
    let settings = icon_button(p, "open-settings", shown, shown, &SLIDERS, ink, SIZE);
    [
        mute.radius(12.0)
            .on_press(move |s: &mut S| s.view_state_mut().mute_notifications(!muted)),
        settings
            .radius(12.0)
            .border(1.0, p.hairline)
            .checked(v.show_settings)
            .on_press(|s: &mut S| {
                let v = s.view_state_mut();
                v.emoji_picker = None;
                v.close_dialogs();
                v.show_settings = true;
            }),
    ]
}

/// A titled part of the dialog.
fn section(p: &Palette, key: &'static str, title: &'static str) -> El {
    col()
        .key(key)
        .role("group")
        .label(title)
        .w_full()
        .shrink_by(0.0)
        .gap(6.0)
        .child(
            text(title)
                .key("title")
                .role("heading")
                .font(SECTION)
                .color(p.text_faint)
                .w_full()
                .wrap(),
        )
}

/// A setting that is on or off. All of the row presses.
fn switch_row(p: &Palette, key: &'static str, label: &'static str, hint: &str, on: bool) -> El {
    let knob = el()
        .key("knob")
        .size(14.0, 14.0)
        .radius(7.0)
        .shrink_by(0.0)
        .fill(if on { p.accent_text } else { p.text_muted });
    let track = row()
        .key("track")
        .size(34.0, 20.0)
        .shrink_by(0.0)
        .px(3.0)
        .radius(10.0)
        .center_y()
        .a11y_hidden()
        .fill(if on { p.accent } else { p.raised })
        .border(1.0, if on { p.accent } else { p.offline });
    row()
        .key(key)
        .role("switch")
        .label(label)
        .help(hint.to_owned())
        .checked(on)
        .w_full()
        .gap(12.0)
        .px(8.0)
        .py(6.0)
        .radius(6.0)
        .center_y()
        .hover(p.raised)
        .child(
            col()
                .key("about")
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(label)
                        .key("label")
                        .font(BODY)
                        .color(p.text)
                        .w_full()
                        .wrap()
                        .a11y_hidden(),
                )
                .child(
                    text(hint.to_owned())
                        .key("hint")
                        .font(SMALL)
                        .color(p.text_muted)
                        .w_full()
                        .wrap()
                        .a11y_hidden(),
                ),
        )
        .child(if on {
            track.justify_end().child(knob)
        } else {
            track.child(knob)
        })
}

/// One language to pick. `locale` is `None` for the system's.
fn language<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    locale: Option<&'static str>,
    name: &'static str,
) -> El {
    let on = v.locale_choice.as_deref() == locale;
    let (fill, border) = if on {
        (p.accent.alpha(0.2), p.accent)
    } else {
        (Color::TRANSPARENT, p.hairline)
    };
    el().key(match locale {
        Some(id) => format!("language-{id}"),
        None => "language-system".to_owned(),
    })
    .role("radio")
    .label(name)
    .checked(on)
    .lang(locale.unwrap_or(v.effective_locale()))
    .h(26.0)
    .max_w_full()
    .px(10.0)
    .radius(13.0)
    .center()
    .fill(fill)
    .border(1.0, border)
    .hover(p.raised)
    .on_press(move |s: &mut S| s.view_state_mut().choose_locale(locale))
    .child(
        text(name)
            .key("name")
            .font(SMALL)
            .color(p.text)
            .dir(Direction::Auto)
            .min_w(0.0)
            .max_w_full()
            .truncate()
            .a11y_hidden(),
    )
}

/// Who handles `zulip://` links, and the button that changes it.
fn links<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let login = &v.login;
    let (key, label, action) = if login.zulip_scheme_opted_in {
        (
            "settings-restore-links",
            t!(tr, "login.sso_restore"),
            UrlSchemeAction::RestoreZulipSso,
        )
    } else {
        (
            "settings-allow-links",
            t!(tr, "login.sso_opt_in"),
            UrlSchemeAction::OptInZulipSso,
        )
    };
    let status = if login.zulip_scheme_opted_in {
        t!(tr, "login.sso_scheme_ready")
    } else if login.zulip_scheme_owned_by_other {
        t!(tr, "login.sso_scheme_owned")
    } else {
        t!(tr, "login.sso_scheme_notice")
    };
    let line = |key: &'static str, line: &str| {
        text(line.to_owned())
            .key(key)
            .role("status")
            .font(SMALL)
            .color(p.text_muted)
            .w_full()
            .wrap_anywhere()
    };
    section(p, "settings-links", t!(tr, "settings.links"))
        .child(line("status", status))
        .children(
            login
                .zulip_scheme_status
                .as_deref()
                .map(|result| line("result", result).color(p.text)),
        )
        .child(
            row().key("buttons").w_full().child(
                small_button(p, key, label, label, false)
                    // Giving the links away would lose the answer the browser is about to send.
                    .disabled(login.sso_in_progress.is_some())
                    .on_press(move |s: &mut S| {
                        s.view_state_mut().pending_url_scheme_action = Some(action);
                    }),
            ),
        )
}

fn about<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let shortcuts = t!(tr, "help.title");
    let update = v.available_update.as_ref().map(|update| {
        row()
            .key("update")
            .w_full()
            .flex_wrap()
            .gap(8.0)
            .center_y()
            .child(update_button::<S>(p, tr, update))
            .children(update_notes_button::<S>(p, tr, update))
    });
    section(p, "settings-about", t!(tr, "settings.about"))
        .child(
            row()
                .key("line")
                .w_full()
                .flex_wrap()
                .gap(10.0)
                .center_y()
                .child(
                    small_button(p, "settings-shortcuts", shortcuts, shortcuts, false).on_press(
                        |s: &mut S| {
                            let v = s.view_state_mut();
                            v.show_settings = false;
                            v.show_shortcuts_help = true;
                        },
                    ),
                )
                .child(
                    text(t!(
                        tr,
                        "status.version",
                        version = env!("CARGO_PKG_VERSION")
                    ))
                    .key("version")
                    .font(SMALL)
                    .color(p.text_muted),
                ),
        )
        .children(update)
}

fn reading<S: HasViewState>(p: &Palette, v: &PiluzViewState, tr: Tr) -> El {
    let on = v.auto_mark_read;
    let hint = if on {
        t!(tr, "header.auto_mark_on")
    } else {
        t!(tr, "header.auto_mark_off")
    };
    section(p, "settings-reading", t!(tr, "settings.reading")).child(
        switch_row(
            p,
            "settings-auto-mark",
            t!(tr, "header.auto_mark"),
            hint,
            on,
        )
        .on_press(push_action::<S>(UiAction::SetAutoMarkRead(!on))),
    )
}

/// The open dialog over the window, or nothing.
pub(crate) fn settings_dialog<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> Option<El> {
    if !v.show_settings {
        return None;
    }
    let tr = v.tr();
    let title = t!(tr, "rail.settings");
    let close = |s: &mut S| s.view_state_mut().show_settings = false;
    let muted = v.notifications_muted;
    let notifications = section(
        p,
        "settings-notifications",
        t!(tr, "settings.notifications"),
    )
    .child(
        switch_row(
            p,
            "settings-mute",
            t!(tr, "settings.mute_desktop"),
            t!(tr, "settings.mute_hint"),
            muted,
        )
        .on_press(move |s: &mut S| s.view_state_mut().mute_notifications(!muted)),
    );
    let languages = section(p, "settings-language", t!(tr, "settings.language")).child(
        row()
            .key("languages")
            .role("radiogroup")
            .label(t!(tr, "settings.language"))
            .w_full()
            .flex_wrap()
            .gap(6.0)
            .child(language::<S>(p, v, None, t!(tr, "settings.system_default")))
            .children(
                LANGUAGES
                    .iter()
                    .map(|(id, name)| language::<S>(p, v, Some(id), name)),
            ),
    );
    let reading = v.active_account().map(|_| reading::<S>(p, v, tr));
    Some(
        el().key("settings-backdrop")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .px(16.0)
            .center()
            .fill(Color::BLACK.alpha(0.4))
            .child(
                col()
                    .key("settings")
                    .role("dialog")
                    .label(title)
                    .modal(true, close)
                    // The window's handlers do not run behind a modal.
                    .key_layer(layer_key::<S>)
                    .w_full()
                    .max_w(460.0)
                    .max_h_frac(0.92)
                    .padding(20.0)
                    .gap(12.0)
                    .radius(10.0)
                    .fill(p.sidebar)
                    .border(1.0, p.hairline)
                    .child(dialog_header(
                        p,
                        title,
                        action_button(p, "settings-close", "×", t!(tr, "settings.close"))
                            .on_press(close),
                    ))
                    .child(
                        col()
                            .key("settings-body")
                            .w_full()
                            .shrink()
                            .min_h(0.0)
                            .gap(16.0)
                            .scroll(ScrollSpec::default())
                            .child(notifications)
                            .children(reading)
                            .child(languages)
                            .child(links::<S>(p, v))
                            .child(about::<S>(p, v)),
                    ),
            ),
    )
}
