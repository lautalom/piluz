//! What the user shows others about themselves: whether they are online or invisible, and their
//! status. The same controls are in Settings and in the dialog the sidebar's last row opens.

use std::fmt;

use rune::{
    Align, Direction, El, Key, KeyEvent, ScrollSpec, Side, TextEdit, TextStyle, Tx, col, el, row,
    text,
};
use zmodel::{
    ConnectionState, OwnUpdateError, OwnUpdateState, PresenceStatus, StatusEmoji, UiAction,
    UserStatus,
};

use crate::composer::{action_button, small_button};
use crate::default_avatars::{preset_avatar_picker, user_avatar};
use crate::emoji::{EmojiEntry, search_emoji};
use crate::i18n::{Tr, t};
use crate::overlay::ActiveOverlay;
use crate::profile::ProfileView;
use crate::render_doc::decode_unicode_emoji;
use crate::settings::{choice, choices, section};
use crate::shortcuts::{has_command_mods, layer_key};
use crate::state::{HasViewState, PiluzViewState, initials};
use crate::theme::{BODY, HEADING, Palette, SMALL};
use crate::view::{
    dialog_header, modal_backdrop, modal_search_input, push_action, single_line_input,
};

/// Key of the sidebar row that opens the dialog.
pub(crate) const TRIGGER: &str = "own-status";
/// Key of the open dialog.
pub(crate) const PANEL: &str = "own-status-panel";
/// Diameter of the user's avatar preview in the sidebar footer card.
pub(crate) const OWN_STATUS_ROW_AVATAR: f32 = 34.0;
/// Diameter of the user's avatar preview in the OwnStatus dialog header.
pub(crate) const OWN_STATUS_HEADER_AVATAR: f32 = 48.0;
const ROW_INITIALS: TextStyle = TextStyle::new(13.0, 600.0);
const HEADER_INITIALS: TextStyle = TextStyle::new(18.0, 600.0);
const TEXT: &str = "status-text";
const EMOJI: &str = "status-emoji";
const SEARCH: &str = "status-emoji-search";
/// The most emoji the picker shows.
const PICKER_LIMIT: usize = 200;

/// The status the user is writing. `Debug` prints lengths only.
#[derive(Clone, Default)]
pub struct StatusEditor {
    pub(crate) text: TextEdit,
    pub(crate) emoji: Option<StatusEmoji>,
    /// The search of the emoji picker, while that is open.
    pub(crate) picker: Option<TextEdit>,
    /// The user's status as the server last named it.
    base: UserStatus,
}

impl fmt::Debug for StatusEditor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StatusEditor")
            .field("status", &self.draft())
            .field("picker_open", &self.picker.is_some())
            .finish_non_exhaustive()
    }
}

impl StatusEditor {
    fn of(status: &UserStatus) -> Self {
        Self {
            text: TextEdit::new(&status.text),
            emoji: status.emoji.clone(),
            picker: None,
            base: status.clone(),
        }
    }

    /// What Save sends.
    fn draft(&self) -> UserStatus {
        UserStatus {
            text: self.text.text.trim().to_owned(),
            emoji: self.emoji.clone(),
        }
    }

    fn is_edited(&self) -> bool {
        self.draft() != self.base
    }

    fn is_too_long(&self) -> bool {
        self.text.text.trim().chars().count() > zmodel::MAX_STATUS_TEXT_CHARS
    }
}

/// A status Piluz suggests, with the emoji Zulip's own apps use for it.
struct Preset {
    key: &'static str,
    emoji: &'static str,
    code: &'static str,
}

const PRESETS: [Preset; 7] = [
    preset("status-busy", "working_on_it", "1f6e0"),
    preset("status-meeting", "calendar", "1f4c5"),
    preset("status-commuting", "bus", "1f68c"),
    preset("status-sick", "hurt", "1f915"),
    preset("status-vacation", "palm_tree", "1f334"),
    preset("status-remote", "house", "1f3e0"),
    preset("status-office", "office", "1f3e2"),
];

const fn preset(key: &'static str, emoji: &'static str, code: &'static str) -> Preset {
    Preset { key, emoji, code }
}

impl Preset {
    fn name(&self, tr: Tr) -> &'static str {
        match self.key {
            "status-busy" => t!(tr, "own_status.busy"),
            "status-meeting" => t!(tr, "own_status.meeting"),
            "status-commuting" => t!(tr, "own_status.commuting"),
            "status-sick" => t!(tr, "own_status.sick"),
            "status-vacation" => t!(tr, "own_status.vacation"),
            "status-remote" => t!(tr, "own_status.remote"),
            _ => t!(tr, "own_status.office"),
        }
    }

    fn status_emoji(&self) -> StatusEmoji {
        StatusEmoji {
            name: self.emoji.to_owned(),
            code: self.code.to_owned(),
            reaction_type: "unicode_emoji".to_owned(),
        }
    }
}

/// The character of a status emoji, or `:name:` for one that is an image.
fn glyph(emoji: &StatusEmoji) -> String {
    let name = format!(":{}:", emoji.name);
    if emoji.reaction_type == "unicode_emoji" {
        decode_unicode_emoji(&emoji.code, &name)
    } else {
        name
    }
}

/// The emoji and text of a status on one line.
fn status_line(status: &UserStatus) -> String {
    let emoji = status.emoji.as_ref().map(glyph);
    let parts = emoji.as_deref().into_iter().chain([status.text.as_str()]);
    let parts: Vec<&str> = parts.filter(|part| !part.is_empty()).collect();
    parts.join(" ")
}

impl PiluzViewState {
    /// Brings the editor in step with `next`, before it replaces the projected profile. What the
    /// user is writing stays, unless it was just saved or belongs to another Account.
    pub(crate) fn sync_status_editor(&mut self, next: Option<&ProfileView>) {
        let Some(next) = next else {
            self.status_editor = StatusEditor::default();
            return;
        };
        let before = self.profile.as_ref().filter(|p| p.account == next.account);
        let saved = next.status_update == OwnUpdateState::Idle
            && before.is_some_and(|p| matches!(p.status_update, OwnUpdateState::Updating(_)));
        let editor = &self.status_editor;
        let keep = before.is_some() && !saved && (editor.is_edited() || editor.base == next.status);
        if keep {
            // Save compares with what the server has now, and Clear goes back to it.
            self.status_editor.base = next.status.clone();
        } else {
            self.status_editor = StatusEditor::of(&next.status);
        }
    }

    /// Drops what an earlier visit left in the editor. A status that could not be saved stays, to
    /// be tried again.
    pub(crate) fn restart_status_editor(&mut self) {
        self.avatar_picker_open = false;
        match &self.profile {
            Some(me) if me.status_update == OwnUpdateState::Idle => {
                self.status_editor = StatusEditor::of(&me.status);
            }
            _ => self.status_editor.picker = None,
        }
    }

    pub fn is_own_status_open(&self) -> bool {
        matches!(self.overlay, Some(ActiveOverlay::OwnStatus))
    }

    fn save_status(&mut self) {
        let editor = &self.status_editor;
        if !editor.is_edited() || editor.is_too_long() {
            return;
        }
        let status = editor.draft();
        self.status_editor.picker = None;
        self.push_action(UiAction::SetStatus(status));
    }
}

/// How others see the user: online, invisible, or offline while this client has no connection.
/// `None` while the Organization shows nobody's presence.
fn availability(tr: Tr, v: &PiluzViewState, me: &ProfileView) -> Option<&'static str> {
    if me.presence_disabled {
        None
    } else if !me.presence_enabled {
        Some(t!(tr, "own_status.invisible"))
    } else if is_offline(v) {
        Some(t!(tr, "presence.offline"))
    } else {
        Some(t!(tr, "presence.online"))
    }
}

fn is_offline(v: &PiluzViewState) -> bool {
    v.status.connection != ConnectionState::Connected
}

/// The last row of the sidebar: the user's name, whether others see them online, and their status.
/// It opens the dialog.
pub(crate) fn own_status_button<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> Option<El> {
    let me = v.profile.as_ref().filter(|me| me.user_id.is_some())?;
    let tr = v.tr();
    let shown = availability(tr, v, me);
    let status = status_line(&me.status);
    let label = [Some(me.name.as_str()), shown, Some(status.as_str())];
    let label: Vec<&str> = label
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect();
    let label = label.join(", ");
    let second = if status.is_empty() {
        shown.unwrap_or(t!(tr, "own_status.title")).to_owned()
    } else {
        status
    };
    let online = me.presence_enabled && !is_offline(v);
    let presence = shown.map(|_| {
        if online {
            PresenceStatus::Online
        } else {
            PresenceStatus::Offline
        }
    });
    let pixels = me.avatar_url.as_ref().and_then(|url| v.media.pixels(url));
    let avatar = user_avatar(
        p,
        pixels,
        me.has_custom_picture,
        v.default_avatar_for(&me.account),
        &initials(&me.name),
        me.user_id.map_or(0, |id| id.0),
        OWN_STATUS_ROW_AVATAR,
        ROW_INITIALS,
        presence,
        p.sidebar,
    );
    let line = |key: &'static str, line: String, font, color| {
        text(line)
            .key(key)
            .font(font)
            .color(color)
            .dir(Direction::Auto)
            .w_full()
            .truncate()
            .a11y_hidden()
    };
    Some(
        row()
            .key(TRIGGER)
            .role("button")
            .label(label)
            .help(t!(tr, "own_status.title"))
            .expanded(v.is_own_status_open())
            .w_full()
            .h(52.0)
            .shrink_by(0.0)
            .px(12.0)
            .gap(10.0)
            .center_y()
            .border_sides([1.0, 0.0, 0.0, 0.0], p.hairline)
            .hover(p.raised)
            .focus_ring(2.0, -2.0, p.accent)
            .on_press(|s: &mut S, tx: &mut Tx| {
                let ring = tx.focus_visible();
                let v = s.view_state_mut();
                v.restart_status_editor();
                v.open_overlay(ActiveOverlay::OwnStatus);
                tx.focus_when_shown(TEXT, ring);
            })
            .child(avatar)
            .child(
                col()
                    .key("lines")
                    .grow(1.0)
                    .min_w(0.0)
                    .child(line("name", me.name.clone(), BODY, p.text))
                    .child(line("status", second, SMALL, p.text_muted)),
            ),
    )
}

/// Closes the dialog and hands focus back to the row that opened it.
fn close(v: &mut PiluzViewState, tx: &mut Tx) {
    v.avatar_picker_open = false;
    if v.is_own_status_open() {
        v.close_overlay();
    }
    tx.return_focus(TRIGGER, tx.focus_visible());
}

/// Closes the emoji picker. Focus inside it goes back to the button that opens it.
fn close_picker(v: &mut PiluzViewState, tx: &mut Tx) {
    v.status_editor.picker = None;
    tx.focus_when_shown(EMOJI, tx.focus_visible());
}

fn panel_key<S: HasViewState>(s: &mut S, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let v = s.view_state_mut();
    if ev.key == Key::Escape && !has_command_mods(ev) {
        close(v, tx);
        return true;
    }
    layer_key(s, ev, tx)
}

/// The open dialog, over its row while the sidebar shows it, else in the middle of the window.
pub(crate) fn own_status_panel<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    sidebar_shown: bool,
) -> Option<El> {
    if !v.is_own_status_open() {
        return None;
    }
    let me = v.profile.as_ref().filter(|me| me.user_id.is_some())?;
    let tr = v.tr();
    let title = t!(tr, "own_status.title");
    let done = |s: &mut S, tx: &mut Tx| close(s.view_state_mut(), tx);
    let close_label = t!(tr, "composer.close");
    let card = col()
        .key(PANEL)
        .role("dialog")
        .label(title)
        .modal_tx(true, done)
        // The window's handlers do not run behind a modal.
        .key_layer(panel_key::<S>)
        .w(360.0)
        .max_w_frac(0.95)
        .max_h_frac(0.85)
        .padding(16.0)
        .gap(12.0)
        .radius(10.0)
        .fill(p.sidebar)
        .border(1.0, p.hairline)
        .child(dialog_header(
            p,
            title,
            action_button(p, "status-close", "×", close_label).on_press(done),
            true,
        ))
        .child(
            col()
                .key("status-body")
                .w_full()
                .shrink()
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(
                    col()
                        .key("status-sections")
                        .w_full()
                        .shrink_by(0.0)
                        .gap(12.0)
                        .child(profile_header::<S>(p, v, me))
                        .children(own_status_sections::<S>(p, v, me)),
                ),
        );
    Some(if sidebar_shown && !v.login.open {
        card.anchored_fit(TRIGGER, Side::Top, Align::Start, 6.0)
    } else {
        modal_backdrop(p, "own-status-backdrop").child(card)
    })
}

/// Profile preview header at the top of the OwnStatus dialog, with an expandable inline
/// control to customize the local character avatar without leaving the dialog.
fn profile_header<S: HasViewState>(p: &Palette, v: &PiluzViewState, me: &ProfileView) -> El {
    let tr = v.tr();
    let shown = availability(tr, v, me);
    let online = me.presence_enabled && !is_offline(v);
    let presence = shown.map(|_| {
        if online {
            PresenceStatus::Online
        } else {
            PresenceStatus::Offline
        }
    });
    let pixels = me.avatar_url.as_ref().and_then(|url| v.media.pixels(url));
    let avatar = user_avatar(
        p,
        pixels,
        me.has_custom_picture,
        v.default_avatar_for(&me.account),
        &initials(&me.name),
        me.user_id.map_or(0, |id| id.0),
        OWN_STATUS_HEADER_AVATAR,
        HEADER_INITIALS,
        presence,
        p.sidebar,
    );
    let customize_label = t!(tr, "avatar.customize");
    let toggle = small_button(
        p,
        "own-status-avatar-toggle",
        customize_label,
        customize_label,
        false,
    )
    .expanded(v.avatar_picker_open)
    .on_press(|s: &mut S| {
        let v = s.view_state_mut();
        v.avatar_picker_open = !v.avatar_picker_open;
    });

    col()
        .key("own-status-profile")
        .w_full()
        .gap(10.0)
        .child(
            row()
                .key("summary")
                .w_full()
                .flex_wrap()
                .gap(10.0)
                .center_y()
                .child(avatar)
                .child(
                    col()
                        .key("who")
                        .grow(1.0)
                        .min_w(96.0)
                        .gap(2.0)
                        .child(
                            text(me.name.clone())
                                .key("name")
                                .font(HEADING)
                                .color(p.text)
                                .dir(Direction::Auto)
                                .w_full()
                                .truncate(),
                        )
                        .children(shown.map(|shown| {
                            text(shown)
                                .key("availability")
                                .font(SMALL)
                                .color(p.text_muted)
                                .w_full()
                                .truncate()
                        })),
                )
                .child(toggle),
        )
        .children(v.avatar_picker_open.then(|| {
            preset_avatar_picker::<S>(p, v, me, "own-status-avatar", "own-status-avatar-reset")
        }))
}

/// A line of small text under the controls: a hint or, with the role `alert`, an error.
fn note(p: &Palette, key: &'static str, role: &'static str, line: String) -> El {
    let color = if role == "alert" {
        p.danger
    } else {
        p.text_muted
    };
    text(line)
        .key(key)
        .role(role)
        .font(SMALL)
        .color(color)
        .w_full()
        .wrap_anywhere()
}

/// Why the last change did not happen, unless the hint about the lost connection says it.
fn failure<T>(tr: Tr, update: &OwnUpdateState<T>, offline: bool) -> Option<String> {
    match update {
        OwnUpdateState::Failed(OwnUpdateError::Offline) if offline => None,
        OwnUpdateState::Failed(OwnUpdateError::Offline) => {
            Some(t!(tr, "own_status.no_connection").to_owned())
        }
        OwnUpdateState::Failed(OwnUpdateError::Request(reason)) => {
            Some(t!(tr, "own_status.failed", reason = reason.as_str()))
        }
        OwnUpdateState::Idle | OwnUpdateState::Updating(_) => None,
    }
}

/// The controls for the user's presence and status, for Settings and for the dialog.
pub(crate) fn own_status_sections<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    me: &ProfileView,
) -> [El; 2] {
    [visibility::<S>(p, v, me), editor::<S>(p, v, me)]
}

fn visibility<S: HasViewState>(p: &Palette, v: &PiluzViewState, me: &ProfileView) -> El {
    let tr = v.tr();
    let offline = is_offline(v);
    let updating = matches!(me.presence_update, OwnUpdateState::Updating(_));
    let hint = if me.presence_disabled {
        Some(t!(tr, "own_status.presence_disabled"))
    } else if offline {
        Some(t!(tr, "own_status.offline"))
    } else if updating {
        Some(t!(tr, "own_status.saving"))
    } else if !me.presence_enabled {
        Some(t!(tr, "own_status.invisible_hint"))
    } else {
        None
    };
    let title = t!(tr, "own_status.availability");
    let option = |key: &str, name: &'static str, enabled: bool| {
        choice(p, key.to_owned(), name, me.presence_enabled == enabled)
            .disabled(offline || updating || me.presence_disabled)
            .on_press(push_action::<S>(UiAction::SetPresenceEnabled(enabled)))
    };
    section(p, "settings-availability", title)
        .child(
            choices("availability", title)
                .child(option("show-online", t!(tr, "presence.online"), true))
                .child(option(
                    "go-invisible",
                    t!(tr, "own_status.invisible"),
                    false,
                )),
        )
        .children(hint.map(|hint| note(p, "note", "status", hint.to_owned())))
        .children(
            failure(tr, &me.presence_update, offline).map(|why| note(p, "error", "alert", why)),
        )
}

fn status_text<S: HasViewState>(s: &mut S) -> &mut TextEdit {
    &mut s.view_state_mut().status_editor.text
}

fn editor<S: HasViewState>(p: &Palette, v: &PiluzViewState, me: &ProfileView) -> El {
    let tr = v.tr();
    let draft = &v.status_editor;
    let offline = is_offline(v);
    let updating = matches!(me.status_update, OwnUpdateState::Updating(_));
    let blocked = offline || updating;
    let hint = if draft.is_too_long() {
        let limit = zmodel::MAX_STATUS_TEXT_CHARS;
        Some(t!(tr, "own_status.too_long", limit = limit))
    } else if updating {
        Some(t!(tr, "own_status.saving").to_owned())
    } else if offline {
        Some(t!(tr, "own_status.offline").to_owned())
    } else {
        None
    };
    let choose = t!(tr, "own_status.emoji");
    let (shown, name) = match &draft.emoji {
        Some(emoji) => (glyph(emoji), emoji.name.as_str()),
        None => (
            t!(tr, "composer.emoji").to_owned(),
            t!(tr, "composer.emoji"),
        ),
    };
    let emoji_button = el()
        .key(EMOJI)
        .role("button")
        // What is drawn comes first, for those who speak the name of what they see.
        .label(format!("{name}, {choose}"))
        .help(choose)
        .expanded(draft.picker.is_some())
        .h(30.0)
        .min_w(34.0)
        .max_w(120.0)
        .shrink_by(0.0)
        .px(6.0)
        .radius(6.0)
        .center()
        .fill(p.raised)
        .hover(p.hairline)
        .disabled(updating)
        .on_press(|s: &mut S, tx: &mut Tx| {
            let v = s.view_state_mut();
            if v.status_editor.picker.is_some() {
                close_picker(v, tx);
            } else {
                v.status_editor.picker = Some(TextEdit::default());
                tx.focus_when_shown(SEARCH, false);
            }
        })
        .child(
            text(shown)
                .key("glyph")
                .font(BODY)
                .color(p.text)
                .max_w_full()
                .truncate()
                .a11y_hidden(),
        );
    let label = t!(tr, "own_status.text");
    let field = single_line_input(p, &draft.text, BODY, TEXT, label, label)
        .grow(1.0)
        .min_w(0.0)
        .h(30.0)
        .px(8.0)
        .radius(6.0)
        .fill(p.window)
        .disabled(updating)
        .on_edit(status_text::<S>)
        .on_submit(|s: &mut S, _: &mut Tx| {
            let v = s.view_state_mut();
            if !is_offline(v) {
                v.save_status();
            }
        });
    let presets = PRESETS.iter().map(|preset| {
        let name = preset.name(tr);
        let emoji = preset.status_emoji();
        let shown = format!("{} {name}", glyph(&emoji));
        small_button(p, preset.key, &shown, name, false)
            .disabled(updating)
            .on_press(move |s: &mut S| {
                let editor = &mut s.view_state_mut().status_editor;
                editor.text = TextEdit::new(name);
                editor.emoji = Some(emoji.clone());
                editor.picker = None;
            })
    });
    let save = t!(tr, "message.save");
    let clear = t!(tr, "own_status.clear");
    section(p, "settings-status", t!(tr, "own_status.section"))
        .child(
            row()
                .key("status-fields")
                .w_full()
                .gap(6.0)
                .center_y()
                .child(emoji_button)
                .child(field),
        )
        .children(
            draft
                .picker
                .as_ref()
                .map(|search| picker::<S>(p, tr, search, draft.emoji.is_some())),
        )
        .child(
            row()
                .key("status-presets")
                .role("group")
                .label(t!(tr, "own_status.presets"))
                .w_full()
                .flex_wrap()
                .gap(6.0)
                .children(presets),
        )
        .child(
            row()
                .key("buttons")
                .w_full()
                .flex_wrap()
                .pt(4.0)
                .gap(8.0)
                .child(
                    small_button(p, "status-save", save, save, true)
                        .disabled(blocked || !draft.is_edited() || draft.is_too_long())
                        .on_press(|s: &mut S| s.view_state_mut().save_status()),
                )
                .children((!me.status.is_empty()).then(|| {
                    small_button(p, "status-clear", clear, clear, false)
                        .disabled(blocked)
                        .on_press(|s: &mut S| {
                            let v = s.view_state_mut();
                            // Nothing is left to save once it is gone.
                            v.status_editor = StatusEditor::of(&v.status_editor.base);
                            v.push_action(UiAction::SetStatus(UserStatus::default()));
                        })
                })),
        )
        .children(hint.map(|hint| note(p, "note", "status", hint)))
        .children(failure(tr, &me.status_update, offline).map(|why| note(p, "error", "alert", why)))
}

/// Puts `emoji` in the editor and closes the picker.
fn pick(v: &mut PiluzViewState, emoji: Option<StatusEmoji>, tx: &mut Tx) {
    v.status_editor.emoji = emoji;
    close_picker(v, tx);
}

fn picked(entry: &EmojiEntry) -> StatusEmoji {
    StatusEmoji {
        name: entry.name().to_owned(),
        code: entry.emoji_code().to_owned(),
        reaction_type: entry.reaction_type().to_owned(),
    }
}

/// A search field over the built-in emoji. Escape closes the picker and nothing else.
fn picker<S: HasViewState>(p: &Palette, tr: Tr, search: &TextEdit, has_emoji: bool) -> El {
    let cells = search_emoji(&search.text, &[], PICKER_LIMIT)
        .into_iter()
        .map(|entry| {
            let name = entry.name().to_owned();
            let emoji = picked(&entry);
            el().key(format!("status-emoji-{name}"))
                .role("button")
                .label(name.clone())
                .help(format!(":{name}:"))
                .size(32.0, 32.0)
                .radius(6.0)
                .center()
                .hover(p.raised)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    pick(s.view_state_mut(), Some(emoji.clone()), tx);
                })
                .child(
                    text(entry.glyph().unwrap_or_default().to_owned())
                        .key("glyph")
                        .font(HEADING)
                        .color(p.text)
                        .a11y_hidden(),
                )
        });
    let field = modal_search_input(p, search, SEARCH, t!(tr, "composer.search_emoji"))
        .on_edit_opt(|s: &mut S| s.view_state_mut().status_editor.picker.as_mut())
        .on_submit(|s: &mut S, tx: &mut Tx| {
            let v = s.view_state_mut();
            let Some(search) = &v.status_editor.picker else {
                return;
            };
            if let Some(top) = search_emoji(&search.text, &[], 1).first() {
                pick(v, Some(picked(top)), tx);
            }
        });
    let none = t!(tr, "own_status.no_emoji");
    col()
        .key("status-emoji-picker")
        .role("group")
        .label(t!(tr, "own_status.emoji"))
        .w_full()
        .padding(8.0)
        .gap(6.0)
        .radius(8.0)
        .border(1.0, p.hairline)
        .on_escape(|s: &mut S, tx: &mut Tx| close_picker(s.view_state_mut(), tx))
        .child(field)
        .child(
            col()
                .key("status-emoji-scroll")
                .w_full()
                .max_h(100.0)
                .scroll(ScrollSpec::default())
                .child(
                    row()
                        .key("status-emoji-grid")
                        .w_full()
                        .flex_wrap()
                        .gap(2.0)
                        .children(cells),
                ),
        )
        .children(has_emoji.then(|| {
            small_button(p, "status-no-emoji", none, none, false)
                .on_press(|s: &mut S, tx: &mut Tx| pick(s.view_state_mut(), None, tx))
        }))
}
