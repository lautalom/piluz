//! The Settings dialog, and the two buttons of the sidebar's header: one mutes notifications, the
//! other opens the dialog.
//!
//! What Piluz itself keeps, `app` saves in `settings.json`. A change is queued in
//! [`PiluzViewState::pending_settings`] for it.

use rune::{
    Align, Color, Direction, El, FileDialogOptions, Icon, Key, KeyEvent, ScrollSpec, Side,
    SurfaceFit, Tx, col, el, icon, row, text,
};
use zmodel::{
    AccountId, BackgroundError, BackgroundStrength, BackgroundStyle, ChannelId,
    ChannelIndicatorStyle, ChannelMarker, PresetAvatar, ThemeMode, ThemePreset, UiAction,
};

use crate::background::preview_pattern;
use crate::composer::{EmojiPickerTarget, action_button, send_chord, small_button};
use crate::i18n::{Tr, t};
use crate::icons::{CHECK, CHEVRON_DOWN};
use crate::intent::{HostIntent, UpdateIntent};
use crate::menu::{focus_step, menu_step, menu_text_item};
use crate::overlay::SettingsMenu;
use crate::own_status::own_status_sections;
use crate::profile::picture;
use crate::settings_resize::{DIALOG_MAX_HEIGHT_FRACTION, resize_handles};
use crate::shortcuts::{handle_global_chord, layer_key, settings_chord};
use crate::state::{
    FONT_SIZE_DEFAULT, FONT_SIZE_MAX, FONT_SIZE_MIN, FONT_SIZE_STEP, HasViewState, PiluzViewState,
    SIDEBAR_SECTION_FONT_SIZE_DEFAULT, SIDEBAR_SECTION_FONT_SIZE_MAX,
    SIDEBAR_SECTION_FONT_SIZE_MIN, SIDEBAR_SECTION_FONT_SIZE_STEP, UpdateCheck, UpdateFrequency,
    UpdateMode, UrlSchemeAction, UserPreferences,
};
use crate::theme::{self, BODY, Palette, SECTION, SMALL};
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
    /// The width in points of the Topic name column in the compact Channel view, or `None` for
    /// the default.
    CompactTopicNameWidth(Option<u16>),
    /// The UI font size as a percentage, or `None` for 100%.
    FontSize(Option<u16>),
    /// The sidebar section heading font size in points, or `None` for 13 pt.
    SidebarSectionFontSize(Option<u16>),
    /// The chosen system font family name, or `None` for the default font.
    FontFamily(Option<String>),
    EditEnterAddsLine(bool),
    /// Light, dark, or system-matched appearance polarity.
    ThemeMode(ThemeMode),
    /// Built-in color theme preset.
    ThemePreset(ThemePreset),
    /// Window background wallpaper or pattern style.
    Background(BackgroundStyle),
    /// How strongly the background shows through panes.
    BackgroundStrength(BackgroundStrength),
    /// How each Channel's color is shown in the sidebar.
    ChannelIndicatorStyle(ChannelIndicatorStyle),
    /// Optional local representative emoji for a Channel (`None` clears it).
    ChannelEmoji {
        account_id: AccountId,
        channel_id: ChannelId,
        emoji: Option<String>,
    },
    /// Local marker shape for a Channel, in place of its emoji.
    ChannelMarker {
        account_id: AccountId,
        channel_id: ChannelId,
        marker: ChannelMarker,
    },
    /// Optional local preset character avatar for an Account (`None` resets to initials).
    DefaultAvatar {
        account_id: AccountId,
        preset: Option<PresetAvatar>,
    },
    /// Whether the view of a Channel lists each Topic on one line.
    CompactTopics(bool),
    /// Whether Piluz looks for releases by itself.
    AutomaticUpdates(bool),
    UpdateFrequency(UpdateFrequency),
    /// Custom directory where downloaded files are saved, or `None` for the OS default.
    DownloadDir(Option<String>),
}

impl SettingsChange {
    /// Applies this single change to `prefs`.
    pub fn apply_to(&self, prefs: &mut UserPreferences) {
        match self {
            Self::NotificationsMuted(muted) => prefs.notifications_muted = *muted,
            Self::Locale(locale) => prefs.locale.clone_from(locale),
            Self::SidebarWidth(width) => prefs.sidebar_width = *width,
            Self::DmListWidth(width) => prefs.dm_list_width = *width,
            Self::CompactTopicNameWidth(width) => prefs.compact_topic_name_width = *width,
            Self::FontSize(pct) => prefs.font_size_percent = *pct,
            Self::SidebarSectionFontSize(size) => prefs.sidebar_section_font_size = *size,
            Self::FontFamily(family) => prefs.font_family.clone_from(family),
            Self::EditEnterAddsLine(adds_line) => prefs.edit_enter_adds_line = *adds_line,
            Self::ThemeMode(mode) => prefs.theme_mode = *mode,
            Self::ThemePreset(preset) => prefs.theme_preset = *preset,
            Self::Background(style) => prefs.background = *style,
            Self::BackgroundStrength(strength) => prefs.background_strength = *strength,
            Self::ChannelIndicatorStyle(style) => prefs.channel_indicator_style = *style,
            Self::ChannelEmoji {
                account_id,
                channel_id,
                emoji,
            } => prefs.set_channel_emoji(account_id, *channel_id, emoji.clone()),
            Self::ChannelMarker {
                account_id,
                channel_id,
                marker,
            } => prefs.set_channel_marker(account_id, *channel_id, *marker),
            Self::DefaultAvatar { account_id, preset } => {
                prefs.set_default_avatar(account_id, *preset);
            }
            Self::CompactTopics(compact) => prefs.compact_topics = *compact,
            Self::AutomaticUpdates(automatic) => {
                prefs.update_mode = if *automatic {
                    UpdateMode::Automatic
                } else {
                    UpdateMode::Manual
                };
            }
            Self::UpdateFrequency(frequency) => prefs.update_frequency = *frequency,
            Self::DownloadDir(dir) => {
                prefs.download_dir = UserPreferences::normalized_download_dir(dir.clone());
            }
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum SettingsSection {
    #[default]
    Account,
    Messages,
    Notifications,
    Appearance,
    Language,
    About,
}

impl SettingsSection {
    pub(crate) const ALL: [Self; 6] = [
        Self::Account,
        Self::Messages,
        Self::Notifications,
        Self::Appearance,
        Self::Language,
        Self::About,
    ];

    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Account => "settings-tab-account",
            Self::Messages => "settings-tab-messages",
            Self::Notifications => "settings-tab-notifications",
            Self::Appearance => "settings-tab-appearance",
            Self::Language => "settings-tab-language",
            Self::About => "settings-tab-about",
        }
    }

    fn panel_key(self) -> &'static str {
        match self {
            Self::Account => "account",
            Self::Messages => "messages",
            Self::Notifications => "notifications",
            Self::Appearance => "appearance",
            Self::Language => "language",
            Self::About => "about",
        }
    }

    fn name(self, tr: Tr) -> &'static str {
        match self {
            Self::Account => t!(tr, "settings.account"),
            Self::Messages => t!(tr, "settings.messages"),
            Self::Notifications => t!(tr, "settings.notifications"),
            Self::Appearance => t!(tr, "settings.appearance"),
            Self::Language => t!(tr, "settings.language"),
            Self::About => t!(tr, "settings.about_app"),
        }
    }
}

/// The translated locales with the name each language has for itself, in that order.
pub(crate) const LANGUAGES: &[(&str, &str)] = &[
    ("en", "English"),
    ("es", "Español"),
    ("it", "Italiano"),
    ("pt", "Português"),
];

pub fn offers_language(id: &str) -> bool {
    LANGUAGES.iter().any(|(offered, _)| *offered == id)
}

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
    fn queue_setting(&mut self, change: SettingsChange) {
        change.apply_to(&mut self.shared.prefs);
        self.push_intent(HostIntent::Settings(change));
    }

    /// Turns desktop notifications off or on. The view shows it at once, and `app` saves it.
    fn mute_notifications(&mut self, muted: bool) {
        self.queue_setting(SettingsChange::NotificationsMuted(muted));
    }

    /// Picks the language of the views, or the system's with `None`. `app` applies it, as only it
    /// knows what the system's is.
    fn choose_locale(&mut self, locale: Option<&str>) {
        self.queue_setting(SettingsChange::Locale(locale.map(str::to_owned)));
    }

    fn add_line_with_enter_in_edits(&mut self, adds_line: bool) {
        self.queue_setting(SettingsChange::EditEnterAddsLine(adds_line));
    }

    pub(crate) fn list_topics_compactly(&mut self, compact: bool) {
        self.queue_setting(SettingsChange::CompactTopics(compact));
        self.close_what_asks_about_a_hidden_message();
    }

    /// The compact list draws no message, so a reaction picker or a delete question has nothing
    /// to be about there.
    pub(crate) fn close_what_asks_about_a_hidden_message(&mut self) {
        if !self.lists_compactly() {
            return;
        }
        self.confirm_delete = None;
        let reacting = self
            .emoji_picker
            .as_ref()
            .is_some_and(|p| matches!(p.target, EmojiPickerTarget::Reaction(_)));
        if reacting {
            self.emoji_picker = None;
        }
    }

    fn update_automatically(&mut self, automatic: bool) {
        self.queue_setting(SettingsChange::AutomaticUpdates(automatic));
    }

    fn choose_update_frequency(&mut self, frequency: UpdateFrequency) {
        self.queue_setting(SettingsChange::UpdateFrequency(frequency));
    }

    pub(crate) fn choose_font_size(&mut self, percent: u16) {
        let choice = UserPreferences::normalized_font_size(percent);
        if choice == self.shared.prefs.font_size_percent {
            return;
        }
        self.queue_setting(SettingsChange::FontSize(choice));
    }

    pub(crate) fn choose_sidebar_section_font_size(&mut self, size: u16) {
        let choice = UserPreferences::normalized_sidebar_section_font_size(size);
        if choice == self.shared.prefs.sidebar_section_font_size {
            return;
        }
        self.queue_setting(SettingsChange::SidebarSectionFontSize(choice));
    }

    fn choose_font_family(&mut self, family: Option<String>, tx: &mut Tx) {
        let choice = UserPreferences::normalized_font_family(family);
        self.queue_setting(SettingsChange::FontFamily(choice));
        let (sans, mono) = self.font_family_css();
        self.frame_commands.font_families = None;
        tx.set_font_families(sans, mono);
    }

    fn choose_theme_mode(&mut self, mode: ThemeMode, tx: &mut Tx) {
        if self.shared.prefs.theme_mode == mode {
            return;
        }
        self.queue_setting(SettingsChange::ThemeMode(mode));
        self.frame_commands.color_scheme = None;
        tx.set_color_scheme(self.color_scheme());
    }

    fn choose_theme_preset(&mut self, preset: ThemePreset) {
        if self.shared.prefs.theme_preset == preset {
            return;
        }
        self.queue_setting(SettingsChange::ThemePreset(preset));
    }

    pub(crate) fn default_avatar_for(&self, account_id: &AccountId) -> Option<PresetAvatar> {
        self.shared.prefs.default_avatar(account_id)
    }

    pub(crate) fn choose_default_avatar(
        &mut self,
        account_id: AccountId,
        preset: Option<PresetAvatar>,
    ) {
        let normalized = preset.and_then(PresetAvatar::normalized);
        if self.shared.prefs.default_avatar(&account_id) == normalized {
            return;
        }
        self.queue_setting(SettingsChange::DefaultAvatar {
            account_id,
            preset: normalized,
        });
    }

    fn choose_background(&mut self, style: BackgroundStyle) {
        if self.shared.prefs.background == style {
            return;
        }
        self.queue_setting(SettingsChange::Background(style));
    }

    fn choose_background_strength(&mut self, strength: BackgroundStrength) {
        if self.shared.prefs.background_strength == strength {
            return;
        }
        self.queue_setting(SettingsChange::BackgroundStrength(strength));
    }

    pub(crate) fn set_download_dir(&mut self, dir: Option<String>) {
        let choice = UserPreferences::normalized_download_dir(dir);
        self.shared.download_dir_unavailable = false;
        if choice == self.shared.prefs.download_dir {
            return;
        }
        self.queue_setting(SettingsChange::DownloadDir(choice));
    }

    fn choose_channel_indicator_style(&mut self, style: ChannelIndicatorStyle) {
        if self.shared.prefs.channel_indicator_style == style {
            return;
        }
        self.queue_setting(SettingsChange::ChannelIndicatorStyle(style));
    }

    pub(crate) fn set_channel_emoji(
        &mut self,
        account_id: AccountId,
        channel_id: ChannelId,
        emoji: Option<String>,
    ) {
        let normalized = UserPreferences::normalized_channel_emoji(emoji);
        if self.shared.prefs.channel_emoji(&account_id, channel_id) == normalized.as_deref() {
            return;
        }
        self.queue_setting(SettingsChange::ChannelEmoji {
            account_id,
            channel_id,
            emoji: normalized,
        });
    }

    pub(crate) fn set_channel_marker(
        &mut self,
        account_id: AccountId,
        channel_id: ChannelId,
        marker: ChannelMarker,
    ) {
        let prefs = &self.shared.prefs;
        if prefs.channel_marker(&account_id, channel_id) == marker
            && prefs.channel_emoji(&account_id, channel_id).is_none()
        {
            return;
        }
        self.queue_setting(SettingsChange::ChannelMarker {
            account_id,
            channel_id,
            marker,
        });
    }
}

/// A button with only a picture, which keeps its `size` however little room there is.
pub(crate) fn icon_button(
    p: &Palette,
    key: impl Into<String>,
    label: &str,
    help: &str,
    picture: &'static Icon,
    ink: Color,
    size: (f32, f32),
) -> El {
    el().key(key.into())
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
    let muted = v.shared.prefs.notifications_muted;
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
    let tr = v.tr();
    let shown = t!(tr, "settings.title");
    let help = format!("{shown} ({})", settings_chord(tr));
    let ink = p.text_muted;
    icon_button(
        p,
        "open-settings",
        shown,
        &help,
        &SLIDERS,
        ink,
        HEADER_BUTTON,
    )
    .radius(6.0)
    .checked(v.is_settings_open())
    .on_press(|s: &mut S| s.view_state_mut().open_settings())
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
        .py(5.0)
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
pub(crate) fn choice(p: &Palette, key: String, name: &'static str, on: bool) -> El {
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

/// A row of [`choice`]s that sizes to its contents and wraps within the row it shares.
fn inline_choices(key: &'static str, label: &'static str) -> El {
    row()
        .key(key)
        .role("radiogroup")
        .label(label)
        .max_w_full()
        .flex_wrap()
        .gap(6.0)
}

/// A full-width row of [`choice`]s under the accessible name `label`.
pub(crate) fn choices(key: &'static str, label: &'static str) -> El {
    inline_choices(key, label).w_full()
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
    choice(p, key, name, v.shared.prefs.locale.as_deref() == locale)
        .lang(locale.unwrap_or(v.effective_locale()))
        .on_press(move |s: &mut S| s.view_state_mut().choose_locale(locale))
}

/// Who handles `zulip://` links, and the button that changes it.
fn links<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let login = &v.login;
    let scheme = &v.shared.zulip_scheme;
    let (key, label, action) = if scheme.opted_in {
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
    let status = if scheme.opted_in {
        t!(tr, "login.sso_scheme_ready")
    } else if scheme.owned_by_other {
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
            scheme
                .status
                .as_deref()
                .map(|result| line("result", result).color(p.text)),
        )
        .child(
            row().key("buttons").w_full().child(
                small_button(p, key, label, label, false)
                    // Giving the links away would lose the answer the browser is about to send.
                    .disabled(login.sso_in_progress.is_some())
                    .on_press(move |s: &mut S| {
                        s.view_state_mut()
                            .push_intent(HostIntent::UrlScheme(action));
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
    let current = frequency_name(tr, v.shared.prefs.update_frequency);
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
                .expanded(
                    v.settings_overlay()
                        .is_some_and(|s| s.menu == Some(SettingsMenu::UpdateFrequency)),
                )
                .h(28.0)
                .max_w_full()
                .px(10.0)
                .gap(6.0)
                .center_y()
                .radius(6.0)
                .fill(p.raised)
                .hover(p.hairline)
                .on_press(|s: &mut S| {
                    if let Some(settings) = s.view_state_mut().settings_overlay_mut() {
                        settings.menu = Some(SettingsMenu::UpdateFrequency);
                    }
                })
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
    if let Some(settings) = v.settings_overlay_mut() {
        settings.menu = None;
    }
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
    let open = v
        .settings_overlay()
        .is_some_and(|s| s.menu == Some(SettingsMenu::UpdateFrequency));
    if !(open && v.shared.prefs.automatic_updates()) {
        return None;
    }
    let tr = v.tr();
    let rows = FREQUENCIES.map(|(key, frequency)| {
        let name = frequency_name(tr, frequency);
        let on = v.shared.prefs.update_frequency == frequency;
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
    let automatic = v.shared.prefs.automatic_updates();
    let frequency = automatic.then(|| frequency_picker::<S>(p, v));
    let status = match v.shared.update_check {
        UpdateCheck::Checking => Some(t!(tr, "settings.updates_checking")),
        UpdateCheck::UpToDate if v.shared.available_update.is_none() => {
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
    let update = v.shared.available_update.as_ref().map(|update| {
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
                        .disabled(v.shared.update_check == UpdateCheck::Checking)
                        .on_press(|s: &mut S| {
                            s.view_state_mut()
                                .push_intent(HostIntent::Update(UpdateIntent::CheckNow));
                        }),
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
                        s.view_state_mut().open_shortcuts_help();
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
    let (newline, save) = if v.shared.prefs.edit_enter_adds_line {
        (enter.to_owned(), send_chord(tr))
    } else {
        (format!("Shift+{enter}"), enter.to_owned())
    };
    t!(tr, "message.edit_keys", newline = newline, save = save)
}

fn editing<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let on = v.shared.prefs.edit_enter_adds_line;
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

fn choose_download_dir<S: HasViewState>(s: &mut S, tx: &mut Tx) {
    let v = s.view_state_mut();
    if v.composer.file_dialog_open {
        return;
    }
    let tr = v.tr();
    let directory = v
        .shared
        .prefs
        .download_dir
        .as_deref()
        .or(v.shared.default_download_dir.as_deref())
        .map(std::path::PathBuf::from);
    let options = FileDialogOptions {
        title: t!(tr, "settings.download_dir_choose").to_owned(),
        directory,
        ..FileDialogOptions::default()
    };
    v.composer.file_dialog_open = true;
    tx.open_folder(options, move |s: &mut S, result, _: &mut Tx| {
        let v = s.view_state_mut();
        v.composer.file_dialog_open = false;
        if let Ok(Some(path)) = result
            && let Some(utf8) = path.to_str()
        {
            v.set_download_dir(Some(utf8.to_owned()));
        }
    });
}

fn downloads<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let custom = v.shared.prefs.download_dir.as_deref();
    let unavailable = custom.is_some() && v.shared.download_dir_unavailable;
    let shown_path = custom
        .or(v.shared.default_download_dir.as_deref())
        .unwrap_or_else(|| t!(tr, "settings.download_dir_default"));
    let choose_label = t!(tr, "settings.download_dir_choose");
    let reset_label = t!(tr, "settings.download_dir_reset");
    section(p, "settings-downloads", t!(tr, "settings.downloads"))
        .child(
            text(shown_path.to_owned())
                .key("download-dir-path")
                .role("status")
                .font(SMALL)
                .color(if custom.is_some() && !unavailable {
                    p.text
                } else {
                    p.text_muted
                })
                .w_full()
                .px(8.0)
                .wrap_anywhere(),
        )
        .children(unavailable.then(|| {
            text(t!(tr, "settings.download_dir_unavailable"))
                .key("download-dir-unavailable")
                .role("status")
                .font(SMALL)
                .color(p.danger)
                .w_full()
                .px(8.0)
                .wrap()
        }))
        .child(
            row()
                .key("download-dir-actions")
                .w_full()
                .flex_wrap()
                .gap(8.0)
                .center_y()
                .child(
                    small_button(p, "download-dir-choose", choose_label, choose_label, false)
                        .on_press(choose_download_dir::<S>),
                )
                .children(custom.is_some().then(|| {
                    small_button(p, "download-dir-reset", reset_label, reset_label, false).on_press(
                        |s: &mut S| {
                            s.view_state_mut().set_download_dir(None);
                        },
                    )
                })),
        )
}

fn notifications<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let muted = v.shared.prefs.notifications_muted;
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

/// Key of the button that opens [`font_family_menu`].
const FONT_FAMILY: &str = "font-family";

/// Preset font size percentages shown as quick choices.
const FONT_SIZE_PRESETS: [u16; 4] = [85, 100, 115, 130];

/// Preset sidebar section heading sizes (in points) shown as quick choices.
const SIDEBAR_SECTION_FONT_SIZE_PRESETS: [u16; 4] = [11, 13, 15, 17];

/// Proportional font families installed on the system, sorted by Rune.
fn system_font_families() -> Vec<String> {
    rune::text::installed_families()
        .iter()
        .filter(|f| !f.monospace())
        .map(|f| f.name().to_owned())
        .collect()
}

fn close_font_family_menu(v: &mut PiluzViewState, tx: &mut Tx) {
    if let Some(settings) = v.settings_overlay_mut() {
        settings.menu = None;
    }
    tx.focus(FONT_FAMILY, tx.focus_visible());
}

fn font_family_menu_key<S: HasViewState>(s: &mut S, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let v = s.view_state_mut();
    if let Some(handled) = handle_global_chord(v, ev, tx) {
        return handled;
    }
    if ev.key == Key::Escape {
        close_font_family_menu(v, tx);
        return true;
    }
    let Some(delta) = menu_step(ev) else {
        return false;
    };
    let mut keys = vec!["font-family-default".to_owned()];
    keys.extend(
        system_font_families()
            .into_iter()
            .enumerate()
            .map(|(i, _)| format!("font-family-{i}")),
    );
    focus_step(tx, &keys, delta);
    true
}

/// The open menu under the font family button.
pub(crate) fn font_family_menu<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> Option<El> {
    if !v
        .settings_overlay()
        .is_some_and(|s| s.menu == Some(SettingsMenu::FontFamily))
    {
        return None;
    }
    let tr = v.tr();
    let default_label = t!(tr, "settings.system_default");
    let current = v.shared.prefs.font_family.as_deref();
    let default_on = current.is_none();
    let default_row = menu_text_item(
        p,
        "font-family-default",
        default_label,
        default_label.to_owned(),
        p.text,
    )
    .role("menuitemradio")
    .checked(default_on)
    .children(default_on.then(|| {
        icon(&CHECK, 14.0)
            .key("check")
            .shrink_by(0.0)
            .color(p.accent)
            .a11y_hidden()
    }))
    .on_press(|s: &mut S, tx: &mut Tx| {
        let v = s.view_state_mut();
        v.choose_font_family(None, tx);
        close_font_family_menu(v, tx);
    });
    let default_row = if default_on {
        default_row.autofocus()
    } else {
        default_row
    };
    let families = system_font_families();
    let rows = families.into_iter().enumerate().map(|(i, name)| {
        let on = current == Some(name.as_str());
        let selected_name = name.clone();
        let row = menu_text_item(p, format!("font-family-{i}"), &name, name.clone(), p.text)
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
                v.choose_font_family(Some(selected_name.clone()), tx);
                close_font_family_menu(v, tx);
            });
        if on { row.autofocus() } else { row }
    });
    Some(
        col()
            .key("font-family-menu")
            .role("menu")
            .label(t!(tr, "settings.font_family"))
            .modal_tx(true, |s: &mut S, tx: &mut Tx| {
                close_font_family_menu(s.view_state_mut(), tx);
            })
            .key_layer(font_family_menu_key::<S>)
            .w(240.0)
            .max_h(280.0)
            .scroll(ScrollSpec::default())
            .padding(6.0)
            .gap(2.0)
            .radius(8.0)
            .fill(p.sidebar)
            .border(1.0, p.hairline)
            .child(default_row)
            .children(rows)
            .anchored_fit(FONT_FAMILY, Side::Bottom, Align::End, 4.0),
    )
}

const BACKGROUND_EXTENSIONS: [&str; 5] = ["png", "jpg", "jpeg", "gif", "webp"];

fn choose_background_image<S: HasViewState>(s: &mut S, tx: &mut Tx) {
    let v = s.view_state_mut();
    if v.composer.file_dialog_open {
        return;
    }
    let tr = v.tr();
    let options = FileDialogOptions {
        title: t!(tr, "settings.background_choose").to_owned(),
        ..FileDialogOptions::default()
    }
    .filter(t!(tr, "settings.picture_images"), &BACKGROUND_EXTENSIONS);
    v.composer.file_dialog_open = true;
    tx.open_file(options, move |s: &mut S, result, _: &mut Tx| {
        let v = s.view_state_mut();
        v.composer.file_dialog_open = false;
        if let Ok(Some(path)) = result {
            v.push_intent(HostIntent::SetBackgroundImage(path));
        }
    });
}

fn theme_mode_name(tr: Tr, mode: ThemeMode) -> &'static str {
    match mode {
        ThemeMode::System => t!(tr, "settings.theme_mode_system"),
        ThemeMode::Light => t!(tr, "settings.theme_mode_light"),
        ThemeMode::Dark => t!(tr, "settings.theme_mode_dark"),
    }
}

fn theme_mode_key(mode: ThemeMode) -> &'static str {
    match mode {
        ThemeMode::System => "theme-mode-system",
        ThemeMode::Light => "theme-mode-light",
        ThemeMode::Dark => "theme-mode-dark",
    }
}

fn theme_preset_name(tr: Tr, preset: ThemePreset) -> &'static str {
    match preset {
        ThemePreset::Default => t!(tr, "settings.theme_preset_default"),
        ThemePreset::Paper => t!(tr, "settings.theme_preset_paper"),
        ThemePreset::Grove => t!(tr, "settings.theme_preset_grove"),
        ThemePreset::Ocean => t!(tr, "settings.theme_preset_ocean"),
        ThemePreset::Ember => t!(tr, "settings.theme_preset_ember"),
        ThemePreset::Iris => t!(tr, "settings.theme_preset_iris"),
    }
}

fn theme_preset_key(preset: ThemePreset) -> &'static str {
    match preset {
        ThemePreset::Default => "theme-preset-default",
        ThemePreset::Paper => "theme-preset-paper",
        ThemePreset::Grove => "theme-preset-grove",
        ThemePreset::Ocean => "theme-preset-ocean",
        ThemePreset::Ember => "theme-preset-ember",
        ThemePreset::Iris => "theme-preset-iris",
    }
}

fn background_name(tr: Tr, style: BackgroundStyle) -> &'static str {
    match style {
        BackgroundStyle::None => t!(tr, "settings.background_none"),
        BackgroundStyle::Dots => t!(tr, "settings.background_dots"),
        BackgroundStyle::Grid => t!(tr, "settings.background_grid"),
        BackgroundStyle::Mesh => t!(tr, "settings.background_mesh"),
        BackgroundStyle::Custom => t!(tr, "settings.background_custom"),
    }
}

fn background_key(style: BackgroundStyle) -> &'static str {
    match style {
        BackgroundStyle::None => "background-none",
        BackgroundStyle::Dots => "background-dots",
        BackgroundStyle::Grid => "background-grid",
        BackgroundStyle::Mesh => "background-mesh",
        BackgroundStyle::Custom => "background-custom",
    }
}

fn background_strength_name(tr: Tr, strength: BackgroundStrength) -> &'static str {
    match strength {
        BackgroundStrength::Subtle => t!(tr, "settings.background_subtle"),
        BackgroundStrength::Balanced => t!(tr, "settings.background_balanced"),
        BackgroundStrength::Vivid => t!(tr, "settings.background_vivid"),
    }
}

fn background_strength_key(strength: BackgroundStrength) -> &'static str {
    match strength {
        BackgroundStrength::Subtle => "background-strength-subtle",
        BackgroundStrength::Balanced => "background-strength-balanced",
        BackgroundStrength::Vivid => "background-strength-vivid",
    }
}

fn theme_mode_section<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let label = t!(tr, "settings.theme_mode");
    let current = v.shared.prefs.theme_mode;
    section(p, "settings-theme-mode", label).child(choices("theme-modes", label).children(
        ThemeMode::ALL.map(|mode| {
            let on = current == mode;
            choice(
                p,
                theme_mode_key(mode).to_owned(),
                theme_mode_name(tr, mode),
                on,
            )
            .on_press(move |s: &mut S, tx: &mut Tx| {
                s.view_state_mut().choose_theme_mode(mode, tx);
            })
        }),
    ))
}

fn theme_preview_card<S: HasViewState>(
    p: &Palette,
    preset: ThemePreset,
    name: &'static str,
    width: f32,
    on: bool,
) -> El {
    let tp = theme::palette(preset, p.is_dark);
    let mesh = preview_pattern(BackgroundStyle::Mesh, preset, &tp);
    let mini_sidebar = col()
        .key("mini-sidebar")
        .w(29.0)
        .h_full()
        .padding(3.0)
        .gap(2.5)
        .radius(3.0)
        .fill(tp.sidebar.alpha(0.78))
        .child(
            row()
                .key("mini-active")
                .w_full()
                .h(4.5)
                .radius(2.25)
                .fill(tp.accent),
        )
        .child(
            el().key("mini-ch-1")
                .w(18.0)
                .h(3.0)
                .radius(1.5)
                .fill(tp.text_muted.alpha(0.7)),
        )
        .child(
            row()
                .key("mini-person")
                .gap(2.5)
                .center_y()
                .child(el().key("dot").size(3.5, 3.5).radius(1.75).fill(tp.online))
                .child(
                    el().key("bar")
                        .w(12.0)
                        .h(2.5)
                        .radius(1.25)
                        .fill(tp.text_faint.alpha(0.65)),
                ),
        );
    let mini_content = col()
        .key("mini-content")
        .grow(1.0)
        .h_full()
        .padding(3.0)
        .gap(2.5)
        .radius(3.0)
        .fill(tp.content.alpha(0.72))
        .child(
            row()
                .key("mini-msg-1")
                .w_full()
                .gap(3.0)
                .center_y()
                .child(
                    el().key("av")
                        .size(7.0, 7.0)
                        .radius(3.5)
                        .shrink_by(0.0)
                        .fill(tp.avatar_bg[0]),
                )
                .child(
                    col()
                        .key("lines")
                        .grow(1.0)
                        .gap(1.5)
                        .child(
                            el().key("l1")
                                .w_full()
                                .h(3.0)
                                .radius(1.5)
                                .fill(tp.text.alpha(0.85)),
                        )
                        .child(
                            el().key("l2")
                                .w(28.0)
                                .h(2.5)
                                .radius(1.25)
                                .fill(tp.text_muted.alpha(0.65)),
                        ),
                ),
        )
        .child(
            row()
                .key("mini-bottom")
                .w_full()
                .gap(3.0)
                .center_y()
                .justify_between()
                .child(
                    row()
                        .key("mini-mention")
                        .h(6.5)
                        .px(3.0)
                        .radius(3.0)
                        .center_y()
                        .fill(tp.mention_bg)
                        .child(
                            el().key("mbar")
                                .w(18.0)
                                .h(2.5)
                                .radius(1.25)
                                .fill(tp.mention_text),
                        ),
                )
                .child(el().key("send").size(10.0, 5.0).radius(2.5).fill(tp.accent)),
        );
    let stage = row()
        .key("stage")
        .w_full()
        .h(28.0)
        .padding(2.0)
        .gap(2.0)
        .radius(5.0)
        .fill(tp.window)
        .pixels_fit(&mesh, SurfaceFit::Fill)
        .border(1.0, tp.hairline)
        .a11y_hidden()
        .child(mini_sidebar)
        .child(mini_content);
    let triad = row()
        .key("triad")
        .gap(2.5)
        .center_y()
        .shrink_by(0.0)
        .a11y_hidden()
        .child(
            el().key("c0")
                .size(6.0, 6.0)
                .radius(3.0)
                .fill(tp.atmosphere[0]),
        )
        .child(
            el().key("c1")
                .size(6.0, 6.0)
                .radius(3.0)
                .fill(tp.atmosphere[1]),
        )
        .child(
            el().key("c2")
                .size(6.0, 6.0)
                .radius(3.0)
                .fill(tp.atmosphere[2]),
        );
    let footer = row()
        .key("footer")
        .w_full()
        .px(2.0)
        .gap(6.0)
        .center_y()
        .justify_between()
        .a11y_hidden()
        .child(
            text(name)
                .key("name")
                .font(SMALL)
                .color(p.text)
                .dir(Direction::Auto)
                .min_w(0.0)
                .grow(1.0)
                .truncate(),
        )
        .child(triad);
    col()
        .key(theme_preset_key(preset))
        .role("radio")
        .label(name)
        .checked(on)
        .w(width)
        .max_w_full()
        .padding(3.5)
        .gap(3.0)
        .radius(8.0)
        .fill(if on { p.accent.alpha(0.18) } else { p.raised })
        .hover(p.hairline)
        .border(
            if on { 2.0 } else { 1.0 },
            if on { p.accent } else { p.hairline },
        )
        .on_press(move |s: &mut S| s.view_state_mut().choose_theme_preset(preset))
        .child(stage)
        .child(footer)
}

fn theme_preset_section<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let label = t!(tr, "settings.theme_preset");
    let current = v.shared.prefs.theme_preset;
    let card_width = if v.narrow_window { 118.0 } else { 148.0 };
    section(p, "settings-theme-preset", label).child(choices("theme-presets", label).children(
        ThemePreset::ALL.map(|preset| {
            let on = current == preset;
            let name = theme_preset_name(tr, preset);
            theme_preview_card::<S>(p, preset, name, card_width, on)
        }),
    ))
}

fn background_choice_thumb(
    p: &Palette,
    preset: ThemePreset,
    style: BackgroundStyle,
    custom: Option<&rune::Pixels>,
) -> El {
    let base = el()
        .key("thumb")
        .size(20.0, 14.0)
        .radius(4.0)
        .shrink_by(0.0)
        .fill(p.window)
        .border(1.0, p.hairline)
        .a11y_hidden();
    match style {
        BackgroundStyle::None => base,
        BackgroundStyle::Custom => match custom {
            Some(pixels) => base.pixels_fit(pixels, SurfaceFit::Fill),
            None => base,
        },
        BackgroundStyle::Dots => {
            let tile = preview_pattern(style, preset, p);
            base.pixels_tile(&tile, [20.0, 20.0])
        }
        BackgroundStyle::Grid => {
            let tile = preview_pattern(style, preset, p);
            base.pixels_tile(&tile, [20.0, 20.0])
        }
        BackgroundStyle::Mesh => {
            let mesh = preview_pattern(style, preset, p);
            base.pixels_fit(&mesh, SurfaceFit::Fill)
        }
    }
}

fn background_error_message(tr: Tr, error: BackgroundError) -> &'static str {
    match error {
        BackgroundError::Unreadable => t!(tr, "settings.background_unreadable"),
        BackgroundError::TooLarge => t!(tr, "settings.background_too_large"),
        BackgroundError::Unsupported => t!(tr, "settings.background_unsupported"),
        BackgroundError::DecodeFailed => t!(tr, "settings.background_decode_failed"),
        BackgroundError::SaveFailed => t!(tr, "settings.background_save_failed"),
    }
}

fn background_section<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let label = t!(tr, "settings.background");
    let current = v.shared.prefs.background;
    let preset = v.shared.prefs.theme_preset;
    let custom = v.shared.custom_background.as_ref();
    let has_custom = custom.is_some();
    let style_choices = inline_choices("backgrounds", label).children(
        BackgroundStyle::ALL
            .into_iter()
            .filter(|style| *style != BackgroundStyle::Custom || has_custom)
            .map(|style| {
                let on = current == style;
                let name = background_name(tr, style);
                row()
                    .key(background_key(style))
                    .role("radio")
                    .label(name)
                    .checked(on)
                    .h(28.0)
                    .max_w_full()
                    .px(9.0)
                    .gap(6.0)
                    .radius(14.0)
                    .center_y()
                    .fill(if on { p.accent.alpha(0.2) } else { p.raised })
                    .hover(p.hairline)
                    .on_press(move |s: &mut S| s.view_state_mut().choose_background(style))
                    .child(background_choice_thumb(p, preset, style, custom))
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
            }),
    );
    let choose_label = t!(tr, "settings.background_choose");
    let remove_label = t!(tr, "settings.background_remove");
    let actions = row()
        .key("background-actions")
        .max_w_full()
        .flex_wrap()
        .gap(8.0)
        .center_y()
        .child(
            small_button(p, "background-choose", choose_label, choose_label, false)
                .on_press(choose_background_image::<S>),
        )
        .children(has_custom.then(|| {
            small_button(p, "background-remove", remove_label, remove_label, false).on_press(
                |s: &mut S| {
                    s.view_state_mut()
                        .push_intent(HostIntent::ClearBackgroundImage);
                },
            )
        }));
    let active = current.is_active(has_custom);
    let strength_row = active.then(|| {
        let strength_label = t!(tr, "settings.background_strength");
        let cur_strength = v.shared.prefs.background_strength;
        col()
            .key("background-strength")
            .w_full()
            .gap(6.0)
            .child(
                row()
                    .key("row")
                    .w_full()
                    .flex_wrap()
                    .gap(8.0)
                    .center_y()
                    .child(
                        text(strength_label)
                            .key("label")
                            .font(SMALL)
                            .color(p.text_muted),
                    )
                    .child(
                        inline_choices("background-strengths", strength_label).children(
                            BackgroundStrength::ALL.map(|strength| {
                                let on = cur_strength == strength;
                                choice(
                                    p,
                                    background_strength_key(strength).to_owned(),
                                    background_strength_name(tr, strength),
                                    on,
                                )
                                .on_press(move |s: &mut S| {
                                    s.view_state_mut().choose_background_strength(strength);
                                })
                            }),
                        ),
                    ),
            )
            .child(
                text(t!(tr, "settings.background_hint"))
                    .key("hint")
                    .font(SMALL)
                    .color(p.text_faint)
                    .w_full()
                    .wrap(),
            )
    });
    let error_line = v.shared.background_error.map(|err| {
        text(background_error_message(tr, err))
            .key("background-error")
            .role("status")
            .font(SMALL)
            .color(p.danger)
            .w_full()
            .wrap()
    });
    // The buttons stay outside the radiogroup, which holds only the styles.
    let background_row = row()
        .key("background-row")
        .w_full()
        .flex_wrap()
        .gap(8.0)
        .center_y()
        .child(style_choices)
        .child(actions);
    section(p, "settings-background", label)
        .child(background_row)
        .children(error_line)
        .children(strength_row)
}

fn font_size_section<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let current = v
        .shared
        .prefs
        .font_size_percent
        .unwrap_or(FONT_SIZE_DEFAULT);
    let label = t!(tr, "settings.font_size");
    let dec_disabled = current <= FONT_SIZE_MIN;
    let inc_disabled = current >= FONT_SIZE_MAX;
    let stepper = row()
        .key("font-size-stepper")
        .gap(6.0)
        .center_y()
        .child(
            small_button(p, "font-size-dec", "−", label, false)
                .disabled(dec_disabled)
                .on_press(move |s: &mut S| {
                    s.view_state_mut()
                        .choose_font_size(current.saturating_sub(FONT_SIZE_STEP));
                }),
        )
        .child(
            text(format!("{current}%"))
                .key("font-size-value")
                .font(BODY)
                .color(p.text)
                .min_w(44.0)
                .align(Align::Center),
        )
        .child(
            small_button(p, "font-size-inc", "+", label, false)
                .disabled(inc_disabled)
                .on_press(move |s: &mut S| {
                    s.view_state_mut()
                        .choose_font_size(current.saturating_add(FONT_SIZE_STEP));
                }),
        );
    let presets =
        inline_choices("font-size-presets", label).children(FONT_SIZE_PRESETS.map(|pct| {
            let on = current == pct;
            let name = if pct == FONT_SIZE_DEFAULT {
                t!(tr, "settings.font_size_default").to_owned()
            } else {
                format!("{pct}%")
            };
            el().key(format!("font-size-{pct}"))
                .role("radio")
                .label(name.clone())
                .checked(on)
                .h(26.0)
                .max_w_full()
                .px(10.0)
                .radius(13.0)
                .center()
                .fill(if on { p.accent.alpha(0.2) } else { p.raised })
                .hover(p.hairline)
                .on_press(move |s: &mut S| s.view_state_mut().choose_font_size(pct))
                .child(
                    text(name)
                        .key("name")
                        .font(SMALL)
                        .color(p.text)
                        .min_w(0.0)
                        .max_w_full()
                        .truncate()
                        .a11y_hidden(),
                )
        }));
    section(p, "settings-font-size", label).child(
        row()
            .key("font-size-row")
            .w_full()
            .flex_wrap()
            .gap(10.0)
            .center_y()
            .child(stepper)
            .child(presets),
    )
}

fn sidebar_section_font_size_section<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let current = v.sidebar_section_font_size();
    let label = t!(tr, "settings.sidebar_section_font_size");
    let dec_disabled = current <= SIDEBAR_SECTION_FONT_SIZE_MIN;
    let inc_disabled = current >= SIDEBAR_SECTION_FONT_SIZE_MAX;
    let stepper = row()
        .key("sidebar-section-font-size-stepper")
        .gap(6.0)
        .center_y()
        .child(
            small_button(p, "sidebar-section-font-size-dec", "−", label, false)
                .disabled(dec_disabled)
                .on_press(move |s: &mut S| {
                    s.view_state_mut().choose_sidebar_section_font_size(
                        current.saturating_sub(SIDEBAR_SECTION_FONT_SIZE_STEP),
                    );
                }),
        )
        .child(
            text(format!("{current} pt"))
                .key("sidebar-section-font-size-value")
                .font(BODY)
                .color(p.text)
                .min_w(44.0)
                .align(Align::Center),
        )
        .child(
            small_button(p, "sidebar-section-font-size-inc", "+", label, false)
                .disabled(inc_disabled)
                .on_press(move |s: &mut S| {
                    s.view_state_mut().choose_sidebar_section_font_size(
                        current.saturating_add(SIDEBAR_SECTION_FONT_SIZE_STEP),
                    );
                }),
        );
    let presets = choices("sidebar-section-font-size-presets", label).children(
        SIDEBAR_SECTION_FONT_SIZE_PRESETS.map(|size| {
            let on = current == size;
            let name = if size == SIDEBAR_SECTION_FONT_SIZE_DEFAULT {
                t!(tr, "settings.font_size_default").to_owned()
            } else {
                format!("{size} pt")
            };
            el().key(format!("sidebar-section-font-size-{size}"))
                .role("radio")
                .label(name.clone())
                .checked(on)
                .h(26.0)
                .max_w_full()
                .px(10.0)
                .radius(13.0)
                .center()
                .fill(if on { p.accent.alpha(0.2) } else { p.raised })
                .hover(p.hairline)
                .on_press(move |s: &mut S| {
                    s.view_state_mut().choose_sidebar_section_font_size(size);
                })
                .child(
                    text(name)
                        .key("name")
                        .font(SMALL)
                        .color(p.text)
                        .min_w(0.0)
                        .max_w_full()
                        .truncate()
                        .a11y_hidden(),
                )
        }),
    );
    section(p, "settings-sidebar-section-font-size", label)
        .child(
            row()
                .key("sidebar-section-font-size-row")
                .w_full()
                .flex_wrap()
                .gap(10.0)
                .center_y()
                .child(stepper)
                .child(presets),
        )
        .child(
            text(t!(tr, "settings.sidebar_section_font_size_hint"))
                .key("sidebar-section-font-size-hint")
                .font(SMALL)
                .color(p.text_faint)
                .w_full()
                .wrap(),
        )
}

fn font_family_section<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let label = t!(tr, "settings.font_family");
    let current = v
        .shared
        .prefs
        .font_family
        .as_deref()
        .unwrap_or_else(|| t!(tr, "settings.system_default"));
    section(p, "settings-font-family", label).child(
        row()
            .key("font-family-row")
            .w_full()
            .flex_wrap()
            .px(8.0)
            .gap(10.0)
            .center_y()
            .child(
                text(t!(tr, "settings.font_family_hint"))
                    .key("hint")
                    .font(BODY)
                    .color(p.text_muted)
                    .grow(1.0)
                    .min_w(0.0)
                    .max_w_full()
                    .wrap()
                    .a11y_hidden(),
            )
            .child(
                row()
                    .key(FONT_FAMILY)
                    .role("button")
                    .label(format!("{current}, {label}"))
                    .expanded(
                        v.settings_overlay()
                            .is_some_and(|s| s.menu == Some(SettingsMenu::FontFamily)),
                    )
                    .h(28.0)
                    .max_w_full()
                    .px(10.0)
                    .gap(6.0)
                    .center_y()
                    .radius(6.0)
                    .fill(p.raised)
                    .hover(p.hairline)
                    .on_press(|s: &mut S| {
                        if let Some(settings) = s.view_state_mut().settings_overlay_mut() {
                            settings.menu = Some(SettingsMenu::FontFamily);
                        }
                    })
                    .child(
                        text(current.to_owned())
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
            ),
    )
}

fn topic_list_section<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let on = v.shared.prefs.compact_topics;
    section(p, "settings-topic-list", t!(tr, "channel.topics")).child(
        switch_row(
            p,
            "settings-compact-topics",
            t!(tr, "settings.compact_topics"),
            t!(tr, "settings.compact_topics_hint"),
            on,
        )
        .on_press(move |s: &mut S| s.view_state_mut().list_topics_compactly(!on)),
    )
}

fn channel_indicator_name(tr: Tr, style: ChannelIndicatorStyle) -> &'static str {
    match style {
        ChannelIndicatorStyle::Plain => t!(tr, "settings.channel_indicator_plain"),
        ChannelIndicatorStyle::Dot => t!(tr, "settings.channel_indicator_dot"),
        ChannelIndicatorStyle::Square => t!(tr, "settings.channel_indicator_square"),
        ChannelIndicatorStyle::ColoredName => t!(tr, "settings.channel_indicator_colored_name"),
        ChannelIndicatorStyle::Card => t!(tr, "settings.channel_indicator_card"),
    }
}

fn channel_indicator_key(style: ChannelIndicatorStyle) -> &'static str {
    match style {
        ChannelIndicatorStyle::Plain => "channel-indicator-plain",
        ChannelIndicatorStyle::Dot => "channel-indicator-dot",
        ChannelIndicatorStyle::Square => "channel-indicator-square",
        ChannelIndicatorStyle::ColoredName => "channel-indicator-colored-name",
        ChannelIndicatorStyle::Card => "channel-indicator-card",
    }
}

fn channel_indicator_section<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let label = t!(tr, "settings.channel_indicator");
    let current = v.shared.prefs.channel_indicator_style;
    section(p, "settings-channel-indicator", label).child(
        choices("channel-indicators", label).children(ChannelIndicatorStyle::ALL.map(|style| {
            let on = current == style;
            choice(
                p,
                channel_indicator_key(style).to_owned(),
                channel_indicator_name(tr, style),
                on,
            )
            .on_press(move |s: &mut S| {
                s.view_state_mut().choose_channel_indicator_style(style);
            })
        })),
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
    let on = v.settings_overlay().is_some_and(|s| s.section == section);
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
            s.view_state_mut().select_settings_section(section);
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

const SECTION_TABS_WIDTH: f32 = 156.0;

/// The open dialog over the window, or nothing.
pub(crate) fn settings_dialog<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    window: (f32, f32),
) -> Option<El> {
    let shown = v.settings_overlay()?.section;
    let tr = v.tr();
    let title = t!(tr, "settings.title");
    let close = |s: &mut S| s.view_state_mut().close_settings();
    let groups = match shown {
        SettingsSection::Account => {
            let me = v.profile.as_ref().filter(|me| me.user_id.is_some());
            me.into_iter()
                .flat_map(|me| {
                    let status = own_status_sections::<S>(p, v, me);
                    [picture::<S>(p, v, me)].into_iter().chain(status)
                })
                .chain([links::<S>(p, v)])
                .collect()
        }
        SettingsSection::Messages => v
            .active_account()
            .map(|_| reading::<S>(p, v, tr))
            .into_iter()
            .chain([editing::<S>(p, v), downloads::<S>(p, v)])
            .collect(),
        SettingsSection::Notifications => vec![notifications::<S>(p, v)],
        SettingsSection::Appearance => vec![
            theme_mode_section::<S>(p, v),
            theme_preset_section::<S>(p, v),
            background_section::<S>(p, v),
            channel_indicator_section::<S>(p, v),
            font_size_section::<S>(p, v),
            sidebar_section_font_size_section::<S>(p, v),
            font_family_section::<S>(p, v),
            topic_list_section::<S>(p, v),
        ],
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
        .gap(14.0)
        .scroll(ScrollSpec::default())
        .child(
            col()
                .key(shown.panel_key())
                .w_full()
                .shrink_by(0.0)
                .gap(14.0)
                .children(groups),
        );
    let (parts, body) = if v.narrow_window {
        (col().gap(10.0), body.w_full())
    } else {
        (row().gap(16.0), body.h_full())
    };
    let size = v.settings_size_in(window);
    Some(
        modal_backdrop(p, "settings-backdrop").child(
            modal_card(p, "settings", title, 10.0, close, layer_key::<S>)
                .padding(16.0)
                .w_full()
                .max_w(size.0)
                .h(size.1)
                .max_h_frac(DIALOG_MAX_HEIGHT_FRACTION)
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
                )
                .children(resize_handles::<S>(p, v, size, window)),
        ),
    )
}
