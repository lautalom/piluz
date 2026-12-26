//! The "New direct message" picker: search active users, select one or more, open the
//! Conversation with them.
//!
//! The picker is a modal over the window. It carries the window's key layer, so Escape closes
//! it, `Cmd/Ctrl+1` to `Cmd/Ctrl+9` switch Organization, and single-key shortcuts do nothing.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use rune::{
    Align, Color, Direction, El, Icon, ScrollSpec, TextEdit, Tx, col, el, icon, row, text,
    text_input,
};
use zmodel::{ConversationKey, PresenceStatus, UserId};

use crate::composer::action_button;
use crate::dm_inbox::person_name;
use crate::fold::SearchQuery;
use crate::i18n::{Tr, t};
use crate::shortcuts::layer_key;
use crate::state::{HasViewState, PiluzViewState, label_with_id};
use crate::theme::{BODY, HEADING, Palette, SMALL};
use crate::view::go_to_conversation;

/// How many people the picker lists at once.
pub const DM_PICKER_LIMIT: usize = 24;

const SEARCH: &str = "dm-picker-search";

/// How tall the list of people is while the window has room for it.
const LIST_HEIGHT: f32 = 280.0;

/// A person the picker can start a Direct Message with. `Debug` omits the name and the avatar's
/// URL.
#[derive(Clone, PartialEq, Eq)]
pub struct DmPickerUser {
    pub id: UserId,
    pub full_name: String,
    pub is_bot: bool,
    pub presence: PresenceStatus,
    pub avatar_url: Option<String>,
}

impl fmt::Debug for DmPickerUser {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DmPickerUser")
            .field("id", &self.id)
            .field("is_bot", &self.is_bot)
            .field("presence", &self.presence)
            .field("has_avatar", &self.avatar_url.is_some())
            .finish_non_exhaustive()
    }
}

/// The open picker. `Debug` prints lengths only, never the search text or who is selected.
#[derive(Clone, Default)]
pub struct DmPickerState {
    pub search: TextEdit,
    /// The selected people, in the order they were selected.
    pub selected: Vec<UserId>,
}

impl fmt::Debug for DmPickerState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DmPickerState")
            .field("search_len", &self.search.text.len())
            .field("selected_count", &self.selected.len())
            .finish()
    }
}

impl DmPickerState {
    /// A picker with an empty search and nobody selected.
    pub fn new() -> Self {
        Self::default()
    }
}

/// The people whose name contains `query`, ignoring case and accents, at most
/// [`DM_PICKER_LIMIT`]. Names that start with it come first, and of those, names with the accents
/// of `query` before the rest; within each group the order of `users` stays.
fn matching<'a>(users: &'a [DmPickerUser], query: &str) -> Vec<&'a DmPickerUser> {
    let query = SearchQuery::new(query.trim());
    let later = |name: &str, query: &str| name.contains(query).then(|| !name.starts_with(query));
    let mut found: Vec<_> = users
        .iter()
        .filter_map(|user| Some((query.rank(&user.full_name, later)?, user)))
        .collect();
    found.sort_by_key(|(rank, _)| *rank);
    found.truncate(DM_PICKER_LIMIT);
    found.into_iter().map(|(_, user)| user).collect()
}

/// What someone is called in the picker.
#[derive(Default)]
struct PickerName {
    /// With "(you)" after the current user's.
    name: String,
    /// The user ID, as in `(#123)`, when more than one person has this name.
    disambiguator: Option<String>,
}

impl PickerName {
    /// The name and the disambiguator, for accessible names.
    fn label(&self) -> String {
        label_with_id(&self.name, self.disambiguator.as_deref())
    }
}

/// What each of `users` is called in the picker.
fn picker_names(
    tr: Tr,
    users: &[DmPickerUser],
    me: Option<UserId>,
) -> BTreeMap<UserId, PickerName> {
    let name = |u: &DmPickerUser| {
        if Some(u.id) == me {
            t!(tr, "people.you_suffix", name = u.full_name)
        } else {
            u.full_name.clone()
        }
    };
    let mut seen = BTreeSet::new();
    let mut shared = BTreeSet::new();
    for user in users {
        let name = name(user);
        if !seen.insert(name.clone()) {
            shared.insert(name);
        }
    }
    users
        .iter()
        .map(|u| {
            let name = name(u);
            let disambiguator = shared.contains(&name).then(|| format!("(#{})", u.id.0));
            let name = PickerName {
                name,
                disambiguator,
            };
            (u.id, name)
        })
        .collect()
}

/// Selects `id`, clearing the search that found them, or takes them out of the selection. Focus
/// goes back to the search field, so the next name can be typed straight away and a Space in it
/// does not press the row again.
fn toggle<S: HasViewState>(id: UserId) -> impl Fn(&mut S, &mut Tx) + 'static {
    move |s: &mut S, tx: &mut Tx| {
        let Some(picker) = s.view_state_mut().dm_picker.as_mut() else {
            return;
        };
        match picker.selected.iter().position(|&u| u == id) {
            Some(i) => {
                picker.selected.remove(i);
            }
            None => {
                picker.selected.push(id);
                picker.search.replace_text(String::new());
            }
        }
        tx.focus(SEARCH, false);
    }
}

/// Opens the Conversation with `targets` and the current user, closes the picker, and moves
/// focus to the composer.
fn open_with(v: &mut PiluzViewState, targets: Vec<UserId>, tx: &mut Tx) {
    if targets.is_empty() {
        return;
    }
    let key = ConversationKey::direct_message(targets.into_iter().chain(v.current_user));
    v.dm_picker = None;
    go_to_conversation(v, key);
    tx.focus_when_shown_in("composer", "body", false);
}

fn start<S: HasViewState>(s: &mut S, tx: &mut Tx) {
    let v = s.view_state_mut();
    let targets = v.dm_picker.as_ref().map(|picker| picker.selected.clone());
    open_with(v, targets.unwrap_or_default(), tx);
}

/// Return in the search field: opens with the selected people, or with the first match while
/// nobody is selected.
fn submit<S: HasViewState>(s: &mut S, tx: &mut Tx) {
    let v = s.view_state_mut();
    let Some(picker) = v.dm_picker.as_ref() else {
        return;
    };
    let targets = if picker.selected.is_empty() {
        matching(&v.active_users, &picker.search.text)
            .first()
            .map(|u| vec![u.id])
            .unwrap_or_default()
    } else {
        picker.selected.clone()
    };
    open_with(v, targets, tx);
}

/// Opens the picker with its search field focused.
pub(crate) fn open_picker<S: HasViewState>(s: &mut S, tx: &mut Tx) {
    let v = s.view_state_mut();
    v.emoji_picker = None;
    v.dm_picker = Some(DmPickerState::new());
    tx.focus_when_shown(SEARCH, false);
}

/// The sidebar button that opens the picker.
pub(crate) fn new_dm_button<S: HasViewState>(p: &Palette, tr: Tr) -> El {
    row()
        .key("new-dm")
        .role("button")
        .label(t!(tr, "sidebar.new_dm"))
        .w_full()
        .h(28.0)
        .px(16.0)
        .center_y()
        .hover(p.raised)
        .on_press(open_picker::<S>)
        .child(
            text(t!(tr, "sidebar.new_dm"))
                .key("text")
                .font(SMALL)
                .color(p.text_muted)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
}

/// A selected person. Pressing the chip takes them out of the selection.
fn chip<S: HasViewState>(p: &Palette, tr: Tr, id: UserId, name: &PickerName) -> El {
    row()
        .key(format!("dm-chip-{}", id.0))
        .role("button")
        .label(t!(tr, "dm_picker.remove", name = name.label()))
        .h(26.0)
        .max_w(200.0)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .radius(13.0)
        .fill(p.accent.alpha(0.2))
        .border(1.0, p.accent)
        .hover(p.raised)
        .on_press(toggle::<S>(id))
        .child(person_name(p, &name.name, name.disambiguator.as_deref(), SMALL).shrink())
        .child(
            text("×")
                .key("remove")
                .font(SMALL)
                .color(p.text)
                .a11y_hidden(),
        )
}

static CHECK: Icon = Icon {
    name: "piluz-check",
    view: 16.0,
    body: r#"<path fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" d="M3.5 8.5l3 3 6-6.5"/>"#,
};

/// The box in front of a person's name. The row that holds it is the checkbox.
fn check_box(p: &Palette, selected: bool) -> El {
    let square = el()
        .key("box")
        .size(16.0, 16.0)
        .shrink_by(0.0)
        .radius(4.0)
        .center()
        .a11y_hidden();
    if selected {
        let mark = icon(&CHECK, 12.0).key("check").color(p.accent_text);
        square.fill(p.accent).child(mark.a11y_hidden())
    } else {
        square.border(1.5, p.text_faint)
    }
}

fn person<S: HasViewState>(p: &Palette, id: UserId, name: &PickerName, selected: bool) -> El {
    row()
        .key(format!("dm-user-{}", id.0))
        .role("checkbox")
        .label(name.label())
        .checked(selected)
        .w_full()
        .h(28.0)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(6.0)
        .fill(if selected {
            p.accent.alpha(0.2)
        } else {
            Color::TRANSPARENT
        })
        .hover(p.raised)
        .on_press(toggle::<S>(id))
        .child(check_box(p, selected))
        .child(person_name(p, &name.name, name.disambiguator.as_deref(), BODY).shrink())
}

/// The open picker over the window, or nothing.
pub(crate) fn dm_picker<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> Option<El> {
    let picker = v.dm_picker.as_ref()?;
    let tr = v.tr();
    let names = picker_names(tr, &v.active_users, v.current_user);
    let nobody = PickerName::default();
    let name = |id: UserId| names.get(&id).unwrap_or(&nobody);
    let close = |s: &mut S| s.view_state_mut().dm_picker = None;
    let chips = (!picker.selected.is_empty()).then(|| {
        row()
            .key("dm-picker-selected")
            .role("group")
            .label(t!(tr, "dm_picker.selected"))
            .w_full()
            .shrink_by(0.0)
            .max_h(90.0)
            .scroll(ScrollSpec::default())
            .flex_wrap()
            .gap(6.0)
            .children(
                picker
                    .selected
                    .iter()
                    .map(|&id| chip::<S>(p, tr, id, name(id))),
            )
    });
    let people = matching(&v.active_users, &picker.search.text);
    // As tall without matches as with a full list, or the dialog would change its height while the
    // user types.
    let region = |key: &'static str| col().key(key).w_full().h(LIST_HEIGHT).shrink().min_h(0.0);
    let list = if people.is_empty() {
        region("dm-picker-empty").child(
            text(t!(tr, "dm_picker.empty"))
                .key("text")
                .role("status")
                .font(BODY)
                .color(p.text_muted)
                .w_full()
                .wrap(),
        )
    } else {
        region("dm-picker-list")
            .role("group")
            .label(t!(tr, "dm_picker.list"))
            .gap(2.0)
            .scroll(ScrollSpec::default())
            .children(
                people
                    .iter()
                    .map(|u| person::<S>(p, u.id, name(u.id), picker.selected.contains(&u.id))),
            )
    };
    let search = text_input(&picker.search, BODY)
        .key(SEARCH)
        .single_line()
        .label(t!(tr, "dm_picker.search"))
        .placeholder(t!(tr, "dm_picker.search"), p.text_faint)
        .dir(Direction::Auto)
        .color(p.text)
        .w_full()
        .h(30.0)
        // Only the list gives up height when the window is short.
        .shrink_by(0.0)
        .px(8.0)
        .align_y(Align::Center)
        .radius(6.0)
        .fill(p.window)
        .border(1.0, p.hairline)
        .on_edit_opt(|s: &mut S| {
            s.view_state_mut()
                .dm_picker
                .as_mut()
                .map(|picker| &mut picker.search)
        })
        .on_submit(submit::<S>);
    let none_selected = picker.selected.is_empty();
    let (fill, ink) = if none_selected {
        (p.raised, p.text_faint)
    } else {
        (p.accent, p.accent_text)
    };
    let start_button = el()
        .key("dm-picker-start")
        .role("button")
        .label(t!(tr, "dm_picker.start"))
        .h(32.0)
        .shrink_by(0.0)
        .px(14.0)
        .radius(6.0)
        .center()
        .fill(fill)
        .disabled(none_selected)
        .on_press(start::<S>)
        .child(
            text(t!(tr, "dm_picker.start"))
                .key("text")
                .font(BODY)
                .color(ink)
                .a11y_hidden(),
        );
    Some(
        // Hangs from a fixed line below the window's top, so chips and a shorter list move only the
        // dialog's lower edge.
        col()
            .key("dm-picker-backdrop")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .px(16.0)
            .pt(48.0)
            .pb(16.0)
            .items_center()
            .justify_start()
            .fill(Color::BLACK.alpha(0.4))
            .child(
                col()
                    .key("dm-picker")
                    .role("dialog")
                    .label(t!(tr, "dm_picker.title"))
                    .modal(true, close)
                    // The window's handlers do not run behind a modal.
                    .key_layer(layer_key::<S>)
                    .w_full()
                    .max_w(440.0)
                    .max_h_frac(0.92)
                    .padding(20.0)
                    .gap(10.0)
                    .radius(10.0)
                    .fill(p.sidebar)
                    .border(1.0, p.hairline)
                    .child(
                        row()
                            .key("header")
                            .w_full()
                            .shrink_by(0.0)
                            .gap(8.0)
                            .center_y()
                            .justify_between()
                            .child(
                                text(t!(tr, "dm_picker.title"))
                                    .key("title")
                                    .font(HEADING)
                                    .color(p.text)
                                    .min_w(0.0)
                                    .truncate(),
                            )
                            .child(
                                action_button(p, "dm-picker-close", "×", t!(tr, "dm_picker.close"))
                                    .on_press(close),
                            ),
                    )
                    .children(chips)
                    .child(search)
                    .child(list)
                    .child(start_button),
            ),
    )
}
