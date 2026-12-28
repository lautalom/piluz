//! The Settings dialog, and the two buttons of the sidebar's header: one mutes notifications, the
//! other opens the dialog.
//!
//! What Piluz itself keeps, `app` saves in `settings.json`. A change is queued in
//! [`PiluzViewState::pending_settings`] for it.

use rune::{
    Align, Color, Direction, El, Icon, Key, KeyEvent, ScrollSpec, Side, Tx, col, el, icon, row,
    text,
};
use zmodel::UiAction;

use crate::composer::{action_button, send_chord, small_button};
use crate::i18n::{Tr, t};
use crate::icons::{CHECK, CHEVRON_DOWN};
use crate::menu::{focus_step, menu_step, menu_text_item};
use crate::profile::picture;
use crate::shortcuts::{handle_global_chord, layer_key};
use crate::state::{HasViewState, PiluzViewState, UpdateCheck, UpdateFrequency, UrlSchemeAction};
use crate::theme::{BODY, Palette, SECTION, SMALL};
use crate::view::{
    dialog_header, modal_backdrop, modal_card, push_action, update_button, update_cancel_button,
    update_error_message, update_notes_button,
};

/// A change to the settings Piluz keeps on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsChange {
    /// Whether desktop notifications are off.
    NotificationsMuted(bool),
    /// The catalog locale to draw in, or `None` to follow the system.
    Locale(Option<String>),
    /// The sidebar's width in points, or `None` for the default.
    SidebarWidth(Option<u16>),
    /// The width in points of the Inbox's list, or `None` for the default.
    DmListWidth(Option<u16>),
    EditEnterAddsLine(bool),
    /// Whether Piluz looks for releases by itself.
    AutomaticUpdates(bool),
    UpdateFrequency(UpdateFrequency),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum SettingsSection {
    #[default]
    Account,
    Messages,
    Notifications,
    Language,
    About,
}

impl SettingsSection {
    pub(crate) const ALL: [Self; 5] = [
        Self::Account,
        Self::Messages,
        Self::Notifications,
        Self::Language,
        Self::About,
    ];

    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Account => "settings-tab-account",
            Self::Messages => "settings-tab-messages",
            Self::Notifications => "settings-tab-notifications",
            Self::Language => "settings-tab-language",
            Self::About => "settings-tab-about",
        }
    }

    fn panel_key(self) -> &'static str {
        match self {
            Self::Account => "account",
            Self::Messages => "messages",
            Self::Notifications => "notifications",
            Self::Language => "language",
            Self::About => "about",
        }
    }

    fn name(self, tr: Tr) -> &'static str {
        match self {
            Self::Account => t!(tr, "settings.account"),
            Self::Messages => t!(tr, "settings.messages"),
            Self::Notifications => t!(tr, "settings.notifications"),
            Self::Language => t!(tr, "settings.language"),
            Self::About => t!(tr, "settings.about_app"),
        }
    }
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

    fn add_line_with_enter_in_edits(&mut self, adds_line: bool) {
        self.edit_enter_adds_line = adds_line;
        self.pending_settings
            .push(SettingsChange::EditEnterAddsLine(adds_line));
    }

    fn update_automatically(&mut self, automatic: bool) {
        self.automatic_updates = automatic;
        self.pending_settings
            .push(SettingsChange::AutomaticUpdates(automatic));
    }

    fn choose_update_frequency(&mut self, frequency: UpdateFrequency) {
        self.update_frequency = frequency;
        self.pending_settings
            .push(SettingsChange::UpdateFrequency(frequency));
    }
}

/// A button with only a picture, which keeps its `size` however little room there is.
pub(crate) fn icon_button(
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
        button.fill(p.danger.alpha(0.2))
    } else {
        button
    }
}

/// Size of the buttons of the sidebar's header.
pub(crate) const HEADER_BUTTON: (f32, f32) = (28.0, 28.0);

/// Turns desktop notifications off and on.
pub(crate) fn notifications_button<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let muted = v.notifications_muted;
    let shown = if muted {
        t!(tr, "header.unmute_notifications")
    } else {
        t!(tr, "header.mute_notifications")
    };
    mute_button(p, "mute-notifications", shown, shown, muted, HEADER_BUTTON)
        .radius(6.0)
        .on_press(move |s: &mut S| s.view_state_mut().mute_notifications(!muted))
}

/// Opens Settings.
pub(crate) fn settings_button<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let shown = t!(v.tr(), "settings.title");
    let ink = p.text_muted;
    icon_button(
        p,
        "open-settings",
        shown,
        shown,
        &SLIDERS,
        ink,
        HEADER_BUTTON,
    )
    .radius(6.0)
    .checked(v.show_settings)
    .on_press(|s: &mut S| {
        let v = s.view_state_mut();
        v.emoji_picker = None;
        v.close_dialogs();
        v.show_settings = true;
    })
}

/// A titled part of the dialog.
pub(crate) fn section(p: &Palette, key: &'static str, title: &'static str) -> El {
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
        // The outline is what shows the switch's edge while it is off (WCAG 1.4.11).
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
            text(label)
                .key("label")
                .font(BODY)
                .color(p.text)
                .grow(1.0)
                .min_w(0.0)
                .wrap()
                .a11y_hidden(),
        )
        .child(if on {
            track.justify_end().child(knob)
        } else {
            track.child(knob)
        })
}

/// One of several values to pick.
fn choice(p: &Palette, key: String, name: &'static str, on: bool) -> El {
    el().key(key)
        .role("radio")
        .label(name)
        .checked(on)
        .h(26.0)
        .max_w_full()
        .px(10.0)
        .radius(13.0)
        .center()
        .fill(if on { p.accent.alpha(0.2) } else { p.raised })
        .hover(p.hairline)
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

/// A row of [`choice`]s under the accessible name `label`.
fn choices(key: &'static str, label: &'static str) -> El {
    row()
        .key(key)
        .role("radiogroup")
        .label(label)
        .w_full()
        .flex_wrap()
        .gap(6.0)
}

/// One language to pick. `locale` is `None` for the system's.
fn language<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    locale: Option<&'static str>,
    name: &'static str,
) -> El {
    let key = match locale {
        Some(id) => format!("language-{id}"),
        None => "language-system".to_owned(),
    };
    choice(p, key, name, v.locale_choice.as_deref() == locale)
        .lang(locale.unwrap_or(v.effective_locale()))
        .on_press(move |s: &mut S| s.view_state_mut().choose_locale(locale))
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

/// Key of the button that opens [`frequency_menu`].
const FREQUENCY: &str = "update-frequency";

/// The values of [`frequency_menu`], with their keys.
const FREQUENCIES: [(&str, UpdateFrequency); 3] = [
    ("updates-one-day", UpdateFrequency::OneDay),
    ("updates-three-days", UpdateFrequency::ThreeDays),
    ("updates-seven-days", UpdateFrequency::SevenDays),
];

fn frequency_name(tr: Tr, frequency: UpdateFrequency) -> &'static str {
    match frequency {
        UpdateFrequency::OneDay => t!(tr, "settings.updates_one_day"),
        UpdateFrequency::ThreeDays => t!(tr, "settings.updates_three_days"),
        UpdateFrequency::SevenDays => t!(tr, "settings.updates_seven_days"),
    }
}

/// How often Piluz looks for a release, on the button that opens the menu to change it.
fn frequency_picker<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let how_often = t!(tr, "settings.updates_frequency");
    let current = frequency_name(tr, v.update_frequency);
    row()
        .key("frequency")
        .w_full()
        .flex_wrap()
        .px(8.0)
        .gap(10.0)
        .center_y()
        .child(
            text(how_often)
                .key("hint")
                .font(BODY)
                .color(p.text)
                .grow(1.0)
                .min_w(0.0)
                .max_w_full()
                .wrap()
                .a11y_hidden(),
        )
        .child(
            row()
                .key(FREQUENCY)
                .role("button")
                .label(format!("{current}, {how_often}"))
                .expanded(v.update_frequency_menu)
                .h(28.0)
                .max_w_full()
                .px(10.0)
                .gap(6.0)
                .center_y()
                .radius(6.0)
                .fill(p.raised)
                .hover(p.hairline)
                .on_press(|s: &mut S| s.view_state_mut().update_frequency_menu = true)
                .child(
                    text(current)
                        .key("name")
                        .font(BODY)
                        .color(p.text)
                        .dir(Direction::Auto)
                        .min_w(0.0)
                        .truncate()
                        .a11y_hidden(),
                )
                .child(
                    icon(&CHEVRON_DOWN, 12.0)
                        .key("chevron")
                        .shrink_by(0.0)
                        .color(p.text_muted)
                        .a11y_hidden(),
                ),
        )
}

/// Closes the menu and hands focus back to its button. Settings stays open.
fn close_frequency_menu(v: &mut PiluzViewState, tx: &mut Tx) {
    v.update_frequency_menu = false;
    tx.focus(FREQUENCY, tx.focus_visible());
}

fn frequency_menu_key<S: HasViewState>(s: &mut S, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let v = s.view_state_mut();
    if let Some(handled) = handle_global_chord(v, ev, tx) {
        return handled;
    }
    if ev.key == Key::Escape {
        close_frequency_menu(v, tx);
        return true;
    }
    let Some(delta) = menu_step(ev) else {
        return false;
    };
    focus_step(tx, &FREQUENCIES.map(|(key, _)| key.to_owned()), delta);
    true
}

/// The open menu under the frequency's button. It is over the Settings dialog, whose backdrop
/// covers the window already.
pub(crate) fn frequency_menu<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> Option<El> {
    if !(v.show_settings && v.automatic_updates && v.update_frequency_menu) {
        return None;
    }
    let tr = v.tr();
    let rows = FREQUENCIES.map(|(key, frequency)| {
        let name = frequency_name(tr, frequency);
        let on = v.update_frequency == frequency;
        let row = menu_text_item(p, key, name, name.to_owned(), p.text)
            .role("menuitemradio")
            .checked(on)
            .children(on.then(|| {
                icon(&CHECK, 14.0)
                    .key("check")
                    .shrink_by(0.0)
                    .color(p.accent)
                    .a11y_hidden()
            }))
            .on_press(move |s: &mut S, tx: &mut Tx| {
                let v = s.view_state_mut();
                v.choose_update_frequency(frequency);
                close_frequency_menu(v, tx);
            });
        // Where focus opens.
        if on { row.autofocus() } else { row }
    });
    Some(
        col()
            .key("update-frequency-menu")
            .role("menu")
            .label(t!(tr, "settings.updates_frequency"))
            .modal_tx(true, |s: &mut S, tx: &mut Tx| {
                close_frequency_menu(s.view_state_mut(), tx);
            })
            // The dialog's handlers do not run behind a modal.
            .key_layer(frequency_menu_key::<S>)
            .w(160.0)
            .padding(6.0)
            .gap(2.0)
            .radius(8.0)
            .fill(p.sidebar)
            .border(1.0, p.hairline)
            .children(rows)
            .anchored_fit(FREQUENCY, Side::Bottom, Align::End, 4.0),
    )
}

/// Whether and how often Piluz looks for a release, the button that looks now, and what to do with
/// the release it found.
fn updates<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let automatic = v.automatic_updates;
    let frequency = automatic.then(|| frequency_picker::<S>(p, v));
    let status = match v.update_check {
        UpdateCheck::Checking => Some(t!(tr, "settings.updates_checking")),
        UpdateCheck::UpToDate if v.available_update.is_none() => {
            Some(t!(tr, "settings.updates_current"))
        }
        UpdateCheck::Failed => Some(t!(tr, "settings.updates_check_failed")),
        UpdateCheck::Unavailable => Some(t!(tr, "settings.updates_unavailable")),
        UpdateCheck::Idle | UpdateCheck::UpToDate => None,
    };
    let line = |key: &'static str, line: String| {
        text(line)
            .key(key)
            .role("status")
            .font(SMALL)
            .color(p.text_muted)
            .min_w(0.0)
            .max_w_full()
            .wrap()
    };
    let check = t!(tr, "settings.updates_check");
    let update = v.available_update.as_ref().map(|update| {
        row()
            .key("update")
            .w_full()
            .flex_wrap()
            .gap(8.0)
            .center_y()
            .child(update_button::<S>(p, tr, update))
            .children(update_cancel_button::<S>(p, tr, update))
            .children(update_notes_button::<S>(p, tr, update))
    });
    section(p, "settings-updates", t!(tr, "settings.updates"))
        .child(
            switch_row(
                p,
                "settings-automatic-updates",
                t!(tr, "settings.updates_automatic"),
                t!(tr, "settings.updates_automatic_hint"),
                automatic,
            )
            .on_press(move |s: &mut S| s.view_state_mut().update_automatically(!automatic)),
        )
        .children(frequency)
        .child(
            row()
                .key("check")
                .w_full()
                .flex_wrap()
                .gap(10.0)
                .center_y()
                .child(
                    small_button(p, "settings-check-updates", check, check, false)
                        .disabled(v.update_check == UpdateCheck::Checking)
                        .on_press(|s: &mut S| s.view_state_mut().pending_update_check = true),
                )
                .children(status.map(|status| line("status", status.to_owned()))),
        )
        .children(update_error_message(v).map(|message| line("error", message).color(p.text)))
        .children(update)
}

fn about<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let shortcuts = t!(tr, "help.title");
    section(p, "settings-about", t!(tr, "settings.about")).child(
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
                        v.close_settings();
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

pub(crate) fn edit_keys(v: &PiluzViewState) -> String {
    let tr = v.tr();
    let enter = t!(tr, "key.enter");
    let (newline, save) = if v.edit_enter_adds_line {
        (enter.to_owned(), send_chord(tr))
    } else {
        (format!("Shift+{enter}"), enter.to_owned())
    };
    t!(tr, "message.edit_keys", newline = newline, save = save)
}

fn editing<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let on = v.edit_enter_adds_line;
    let keys = edit_keys(v);
    section(p, "settings-editing", t!(tr, "settings.editing"))
        .child(
            switch_row(
                p,
                "settings-edit-newline",
                t!(tr, "settings.edit_newline"),
                &keys,
                on,
            )
            .on_press(move |s: &mut S| s.view_state_mut().add_line_with_enter_in_edits(!on)),
        )
        .child(
            text(keys)
                .key("keys")
                .font(SMALL)
                .color(p.text_muted)
                .w_full()
                .px(8.0)
                .wrap(),
        )
}

fn notifications<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let muted = v.notifications_muted;
    section(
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
    )
}

fn languages<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    section(p, "settings-language", t!(tr, "settings.language")).child(
        choices("languages", t!(tr, "settings.language"))
            .child(language::<S>(p, v, None, t!(tr, "settings.system_default")))
            .children(
                LANGUAGES
                    .iter()
                    .map(|(id, name)| language::<S>(p, v, Some(id), name)),
            ),
    )
}

fn section_tab<S: HasViewState>(p: &Palette, v: &PiluzViewState, section: SettingsSection) -> El {
    let name = section.name(v.tr());
    let on = v.settings_section == section;
    let tab = row()
        .key(section.key())
        .role("tab")
        .label(name)
        .checked(on)
        .focus_selected(on)
        .shrink_by(0.0)
        .max_w_full()
        .px(10.0)
        .py(6.0)
        .radius(6.0)
        .center_y()
        .hover(p.raised)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            tx.instant();
            s.view_state_mut().settings_section = section;
        })
        .child(
            text(name)
                .key("name")
                .font(BODY)
                .color(if on { p.text } else { p.text_muted })
                .min_w(0.0)
                .max_w_full()
                .wrap()
                .a11y_hidden(),
        );
    if on {
        tab.fill(p.accent.alpha(0.2))
    } else {
        tab
    }
}

fn section_tabs<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tabs = SettingsSection::ALL.map(|section| section_tab::<S>(p, v, section));
    let list = if v.narrow_window {
        row().w_full().flex_wrap().children(tabs)
    } else {
        col()
            .w(SECTION_TABS_WIDTH)
            .children(tabs.map(|tab| tab.w_full()))
    };
    list.key("settings-tabs")
        .role("tablist")
        .label(t!(v.tr(), "settings.title"))
        .shrink_by(0.0)
        .gap(2.0)
        .focus_group()
}

const SECTION_TABS_WIDTH: f32 = 168.0;
const DIALOG_WIDTH: f32 = 660.0;
const DIALOG_HEIGHT_FOR_EVERY_SECTION: f32 = 420.0;

/// The open dialog over the window, or nothing.
pub(crate) fn settings_dialog<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> Option<El> {
    if !v.show_settings {
        return None;
    }
    let tr = v.tr();
    let title = t!(tr, "settings.title");
    let close = |s: &mut S| s.view_state_mut().close_settings();
    let shown = v.settings_section;
    let groups = match shown {
        SettingsSection::Account => {
            let me = v.profile.as_ref().filter(|me| me.user_id.is_some());
            me.map(|me| picture::<S>(p, v, me))
                .into_iter()
                .chain([links::<S>(p, v)])
                .collect()
        }
        SettingsSection::Messages => v
            .active_account()
            .map(|_| reading::<S>(p, v, tr))
            .into_iter()
            .chain([editing::<S>(p, v)])
            .collect(),
        SettingsSection::Notifications => vec![notifications::<S>(p, v)],
        SettingsSection::Language => vec![languages::<S>(p, v)],
        SettingsSection::About => vec![updates::<S>(p, v), about::<S>(p, v)],
    };
    let body = col()
        .key("settings-body")
        .role("tabpanel")
        .label(shown.name(tr))
        .min_h(0.0)
        .min_w(0.0)
        .grow(1.0)
        .gap(16.0)
        .scroll(ScrollSpec::default())
        .child(
            col()
                .key(shown.panel_key())
                .w_full()
                .shrink_by(0.0)
                .gap(16.0)
                .children(groups),
        );
    let (parts, body) = if v.narrow_window {
        (col().gap(12.0), body.w_full())
    } else {
        (row().gap(20.0), body.h_full())
    };
    Some(
        modal_backdrop("settings-backdrop").child(
            modal_card(p, "settings", title, 12.0, close, layer_key::<S>)
                .w_full()
                .max_w(DIALOG_WIDTH)
                .h(DIALOG_HEIGHT_FOR_EVERY_SECTION)
                .max_h_frac(0.92)
                .child(dialog_header(
                    p,
                    title,
                    action_button(p, "settings-close", "×", t!(tr, "settings.close"))
                        .on_press(close),
                    true,
                ))
                .child(
                    parts
                        .key("settings-parts")
                        .w_full()
                        .grow(1.0)
                        .min_h(0.0)
                        .child(section_tabs::<S>(p, v))
                        .child(body),
                ),
        ),
    )
}
