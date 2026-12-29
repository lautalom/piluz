//! Keyboard shortcuts for the main window.
//!
//! Two handlers on the `"window"` element share the work, because Rune routes a key
//! differently depending on where focus is (see Gap 12 in `docs/rune-gaps.md`):
//!
//! - [`preview_key`] is the window's `on_key_preview`. It runs from the root down to the
//!   focused element before text editing, so it sees keys typed into any text field. It
//!   handles the chords that must work while typing (`Cmd/Ctrl+1` to `Cmd/Ctrl+9` and
//!   `Escape`) and the autocomplete popup's keys while the composer body has focus.
//! - [`layer_key`] is the window's `key_layer`. Rune runs one layer at a time, so a second
//!   layer elsewhere switches this one off while it is mounted. Only modals have their own: the
//!   shortcuts help has a handler for itself, and the Direct Message picker, "Browse channels",
//!   and Settings carry [`layer_key`] too, because neither of the window's handlers runs behind a
//!   modal.
//!   With nothing focused it runs first; with focus inside the window it runs at the window
//!   boundary, after the focused element passed the key on. It handles the chords above plus
//!   the single-key shortcuts, and checks [`Tx::text_focused`] and the edit box so typing `i`
//!   or `j` into a text field, or while an edit box is still loading, never fires them.

use rune::{Key, KeyEvent, Tx};
use zmodel::{ActiveView, ConversationKey, UiAction, VisibilityPolicy};

use crate::channel_browser::cancel_leave;
use crate::channel_list::escape_channel_filter;
use crate::composer::{ComposerMode, autocomplete_key, close_emoji_picker};
use crate::dm_inbox::DM_INBOX_SEARCH;
use crate::i18n::{KEYS, Tr, t};
use crate::org_switcher::toggle_org_switcher;
use crate::state::{HasViewState, PiluzViewState};
use crate::view::cancel_remove;

/// Key of the search field in the Conversation pane header.
pub(crate) const SEARCH_INPUT: &str = "search-input";
/// Key of the field in a message's edit box.
pub(crate) const EDIT_INPUT: &str = "edit-input";

/// The keys of one shortcut in the help overlay. Key names that read differently by locale
/// are looked up when the overlay draws.
#[derive(Clone, Copy)]
pub(crate) enum ShortcutKeys {
    Literal(&'static str),
    /// `Ctrl+1 … Ctrl+9`, with the localized name of Ctrl.
    OrgChord,
    /// `Ctrl+Shift+O / o`, with the localized names of Ctrl and Shift.
    Switcher,
    /// The localized name of Enter.
    Enter,
    /// `Ctrl+Enter`, with the localized names of Ctrl and Enter.
    SendChord,
    /// `Shift+M`, with the localized name of Shift.
    ShiftM,
    /// `q / Escape`, with the localized name of Escape. Closes the help overlay.
    CloseHelp,
    /// A letter, then the localized name of an arrow key.
    LetterOr(&'static str, ArrowKey),
    Escape,
}

#[derive(Clone, Copy)]
pub(crate) enum ArrowKey {
    Down,
    Up,
}

/// Every shortcut with its description, for the help overlay.
pub(crate) const SHORTCUTS: &[(ShortcutKeys, rune_i18n::Key)] = &[
    (
        ShortcutKeys::OrgChord,
        rune_i18n::Key::named(KEYS, "shortcut.switch_org"),
    ),
    (
        ShortcutKeys::Switcher,
        rune_i18n::Key::named(KEYS, "shortcut.org_switcher"),
    ),
    (
        ShortcutKeys::Literal("i"),
        rune_i18n::Key::named(KEYS, "shortcut.inbox"),
    ),
    (
        ShortcutKeys::Literal("u"),
        rune_i18n::Key::named(KEYS, "shortcut.unread"),
    ),
    (
        ShortcutKeys::Literal("a"),
        rune_i18n::Key::named(KEYS, "shortcut.feed"),
    ),
    (
        ShortcutKeys::Literal("*"),
        rune_i18n::Key::named(KEYS, "shortcut.starred"),
    ),
    (
        ShortcutKeys::Literal("@"),
        rune_i18n::Key::named(KEYS, "shortcut.mentions"),
    ),
    (
        ShortcutKeys::Literal("/"),
        rune_i18n::Key::named(KEYS, "shortcut.search"),
    ),
    (
        ShortcutKeys::LetterOr("j", ArrowKey::Down),
        rune_i18n::Key::named(KEYS, "shortcut.next"),
    ),
    (
        ShortcutKeys::LetterOr("k", ArrowKey::Up),
        rune_i18n::Key::named(KEYS, "shortcut.previous"),
    ),
    (
        ShortcutKeys::Literal("r"),
        rune_i18n::Key::named(KEYS, "shortcut.reply"),
    ),
    (
        ShortcutKeys::Literal("c"),
        rune_i18n::Key::named(KEYS, "shortcut.new_topic"),
    ),
    (
        ShortcutKeys::Enter,
        rune_i18n::Key::named(KEYS, "shortcut.newline"),
    ),
    (
        ShortcutKeys::SendChord,
        rune_i18n::Key::named(KEYS, "shortcut.send"),
    ),
    (
        ShortcutKeys::ShiftM,
        rune_i18n::Key::named(KEYS, "shortcut.mute"),
    ),
    (
        ShortcutKeys::Literal("?"),
        rune_i18n::Key::named(KEYS, "shortcut.help"),
    ),
    (
        ShortcutKeys::CloseHelp,
        rune_i18n::Key::named(KEYS, "help.close_label"),
    ),
    (
        ShortcutKeys::Escape,
        rune_i18n::Key::named(KEYS, "shortcut.escape"),
    ),
];

/// What the primary shortcut modifier is called: Cmd on macOS, Ctrl elsewhere.
pub(crate) fn modifier_name(tr: Tr, is_macos: bool) -> &'static str {
    if is_macos { "Cmd" } else { t!(tr, "key.ctrl") }
}

/// The Organization index (0-based) for `Cmd/Ctrl+1` to `Cmd/Ctrl+9`.
pub(crate) fn account_chord(ev: &KeyEvent) -> Option<usize> {
    ('1'..='9')
        .position(|c| ev.is_command(c))
        .filter(|_| !(ev.mods.alt || ev.mods.shift))
}

/// `Cmd/Ctrl+Shift+O`, which shows or hides the Organization switcher.
pub(crate) fn is_switcher_chord(ev: &KeyEvent) -> bool {
    ev.is_command('o') && ev.mods.shift && !ev.mods.alt
}

pub(crate) fn select_account(v: &mut PiluzViewState, index: usize) -> bool {
    let Some(org) = v.organizations.get(index) else {
        return false;
    };
    let id = org.account_id.clone();
    v.close_login();
    v.close_dialogs();
    v.close_remove_question();
    v.pending_actions.push(UiAction::SelectAccount(id));
    true
}

/// Escape closes the innermost open thing: the Organization switcher and a Channel's menu, which
/// are modals with their own key layers, then the shortcuts help, Settings, the question about leaving
/// a private Channel, the "Browse channels" dialog it is in, the Direct Message picker, the login
/// form, the question about removing an Organization, a sidebar that covers the Conversation, the
/// emoji picker, the autocomplete popup, a Delete confirmation, the message edit box, then the
/// Inbox's search, the sidebar's Channel filter, and the search of the pane header (each cleared,
/// or unfocused when already empty). Returns false when none of those is open, so Escape keeps its
/// default meaning.
fn escape(v: &mut PiluzViewState, tx: &mut Tx) -> bool {
    if v.show_shortcuts_help {
        v.show_shortcuts_help = false;
        return true;
    }
    if v.show_settings {
        v.close_settings();
        return true;
    }
    if v.channel_browser.is_some() {
        if !cancel_leave(v, tx) {
            v.channel_browser = None;
        }
        return true;
    }
    if v.dm_picker.is_some() {
        v.dm_picker = None;
        return true;
    }
    if v.forward.is_some() {
        v.forward = None;
        return true;
    }
    if v.login.open {
        // As Cancel does. Without an Organization there is nothing to go back to.
        let can_cancel = !v.organizations.is_empty();
        if can_cancel {
            v.close_login();
        }
        return can_cancel;
    }
    if v.remove_question_shown() {
        cancel_remove(v, tx);
        return true;
    }
    // Everything below is in the Conversation, out of sight.
    if v.sidebar_covers_conversation() {
        v.leave_sidebar();
        return true;
    }
    if v.emoji_picker.is_some() {
        close_emoji_picker(v, tx);
        return true;
    }
    if v.composer.autocomplete.is_some() {
        v.dismiss_autocomplete();
        return true;
    }
    if v.confirm_delete.is_some() {
        v.cancel_delete();
        return true;
    }
    if v.edit_box_shown() && (tx.focus_within(EDIT_INPUT) || !tx.text_focused()) {
        v.pending_actions.push(UiAction::CancelEditMessage);
        return true;
    }
    let in_inbox = matches!(v.active_view, Some(ActiveView::Inbox { .. }));
    if (in_inbox && escape_dm_inbox_search(v, tx)) || escape_channel_filter(v, tx) {
        return true;
    }
    if in_inbox {
        // The header with the message search is not on screen.
        return false;
    }
    let search_focused = tx.focus_within(SEARCH_INPUT);
    // Escape typed into another field, such as the composer, is that field's.
    if tx.text_focused() && !search_focused {
        return false;
    }
    let in_search = v
        .active_view
        .as_ref()
        .is_some_and(|view| view.search_query().is_some());
    if !v.search.text.is_empty() || in_search {
        v.search.replace_text(String::new());
        if in_search {
            v.pending_actions.push(UiAction::ClearSearch);
        }
        return true;
    }
    if search_focused {
        tx.blur();
        return true;
    }
    false
}

fn escape_dm_inbox_search(v: &mut PiluzViewState, tx: &mut Tx) -> bool {
    let focused = tx.focus_within(DM_INBOX_SEARCH);
    if tx.text_focused() && !focused {
        return false;
    }
    if !v.dm_inbox_search.text.is_empty() {
        v.clear_dm_inbox_search();
        return true;
    }
    if focused {
        tx.blur();
    }
    focused
}

/// Handles the chords that work everywhere (`Cmd/Ctrl+1..9` and `Cmd/Ctrl+Shift+O`).
pub(crate) fn handle_global_chord(
    v: &mut PiluzViewState,
    ev: &KeyEvent,
    tx: &mut Tx,
) -> Option<bool> {
    if let Some(index) = account_chord(ev) {
        return Some(select_account(v, index));
    }
    if is_switcher_chord(ev) {
        toggle_org_switcher(v, tx, true);
        return Some(true);
    }
    None
}

/// The root's `on_key_preview`: chords that work while a text field has focus.
pub(crate) fn preview_key<S: HasViewState>(s: &mut S, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let v = s.view_state_mut();
    if let Some(handled) = handle_global_chord(v, ev, tx) {
        return handled;
    }
    if ev.key == Key::Escape && !has_command_mods(ev) && escape(v, tx) {
        return true;
    }
    autocomplete_key(v, ev)
}

pub(crate) fn has_command_mods(ev: &KeyEvent) -> bool {
    let m = ev.mods;
    m.cmd || m.ctrl || m.alt || m.logo
}

/// The root's `key_layer`: every shortcut, single keys only while no text field has focus.
pub(crate) fn layer_key<S: HasViewState>(s: &mut S, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let v = s.view_state_mut();
    if let Some(handled) = handle_global_chord(v, ev, tx) {
        return handled;
    }
    if has_command_mods(ev) {
        return false;
    }
    if ev.key == Key::Escape {
        return escape(v, tx);
    }
    // An open edit box turns them off wherever focus is: it takes focus only once its text has
    // loaded, and it is read-only while a save is in flight, when `Tx::text_focused` is false.
    let in_dialog = v.dm_picker.is_some()
        || v.forward.is_some()
        || v.channel_browser.is_some()
        || v.show_settings;
    if tx.text_focused() || v.login.open || in_dialog || v.edit_box_shown() {
        return false;
    }
    // `o` would discard an open picker or question. The chord still opens the switcher over them.
    let asking =
        v.emoji_picker.is_some() || v.confirm_delete.is_some() || v.remove_question_shown();
    if asking && matches!(&ev.key, Key::Text(t) if t == "o") {
        return false;
    }
    match &ev.key {
        Key::Down if !ev.mods.shift => v.move_message_selection(1),
        Key::Up if !ev.mods.shift => v.move_message_selection(-1),
        Key::Text(t) => return single_key(v, t, ev.mods.shift, tx),
        _ => return false,
    }
    true
}

fn single_key(v: &mut PiluzViewState, key: &str, shift: bool, tx: &mut Tx) -> bool {
    match key {
        "i" => open_view(v, ActiveView::Inbox { selected: None }),
        "u" => open_view(v, ActiveView::Unread),
        "a" => open_view(v, ActiveView::CombinedFeed),
        "*" => open_view(v, ActiveView::Starred),
        "@" => open_view(v, ActiveView::Mentions),
        "/" if matches!(v.active_view, Some(ActiveView::Inbox { .. })) => search_dm_inbox(v, tx),
        "/" if uncover_conversation(v) => tx.focus_when_shown(SEARCH_INPUT, true),
        "/" => tx.focus(SEARCH_INPUT, true),
        "j" => v.move_message_selection(1),
        "k" => v.move_message_selection(-1),
        "r" => reply(v, tx),
        "c" => return new_topic(v, tx),
        // With Caps Lock on, `m` alone arrives as `M` too.
        "M" if shift => {
            let Some(action) = topic_mute_action(v) else {
                return false;
            };
            v.pending_actions.push(action);
        }
        "?" => v.show_shortcuts_help = !v.show_shortcuts_help,
        "o" => toggle_org_switcher(v, tx, true),
        _ => return false,
    }
    true
}

/// Switches the main pane to `view`, leaving a new Topic in progress as the sidebar does.
pub(crate) fn open_view(v: &mut PiluzViewState, view: ActiveView) {
    if matches!(v.composer.mode, Some(ComposerMode::NewTopic { .. })) {
        v.leave_new_topic();
    }
    v.leave_sidebar();
    v.pending_actions.push(UiAction::OpenView(view));
}

/// Focuses the search over the Inbox's list, going back to the list if the open Direct Message
/// took its place.
fn search_dm_inbox(v: &mut PiluzViewState, tx: &mut Tx) {
    let covered = uncover_conversation(v);
    let list_hidden = v.conversation.key.is_some() && !v.dm_inbox_is_split();
    if list_hidden {
        open_view(v, ActiveView::Inbox { selected: None });
    }
    if covered || list_hidden {
        tx.focus_when_shown(DM_INBOX_SEARCH, true);
    } else {
        tx.focus(DM_INBOX_SEARCH, true);
    }
}

/// Closes a sidebar that covers the Conversation. Returns whether there was one: the
/// Conversation's fields are then not on screen yet, and focus has to wait for them.
fn uncover_conversation(v: &mut PiluzViewState) -> bool {
    let covered = v.sidebar_covers_conversation();
    if covered {
        v.leave_sidebar();
    }
    covered
}

/// In a feed with a selected message, opens that message's Conversation; otherwise focuses
/// the composer.
fn reply(v: &mut PiluzViewState, tx: &mut Tx) {
    let covered = uncover_conversation(v);
    if v.is_feed_view()
        && let Some(m) = v
            .selected_message_index
            .and_then(|i| v.conversation.messages.get(i))
    {
        let open = m.open_action();
        v.pending_actions.push(open);
        return;
    }
    if covered {
        tx.focus_when_shown_in("composer", "body", true);
    } else {
        tx.focus_in("composer", "body", true);
    }
}

/// Starts a new Topic in the open Conversation's Channel.
fn new_topic(v: &mut PiluzViewState, tx: &mut Tx) -> bool {
    let Some(ConversationKey::ChannelTopic { channel_id, .. }) = &v.conversation.key else {
        return false;
    };
    let channel_id = *channel_id;
    let Some(name) = v
        .sidebar
        .channels
        .iter()
        .find(|c| c.id == channel_id)
        .map(|c| c.name.clone())
    else {
        return false;
    };
    v.enter_new_topic(channel_id, name);
    tx.focus_when_shown("topic-name", true);
    true
}

/// The action that mutes the open Topic, or unmutes it. `None` when no Topic is open. In a muted
/// Channel, unmuting a Topic needs the explicit `Unmuted` policy; elsewhere it goes back to the
/// default.
pub(crate) fn topic_mute_action(v: &PiluzViewState) -> Option<UiAction> {
    let Some(ConversationKey::ChannelTopic { channel_id, topic }) = &v.conversation.key else {
        return None;
    };
    let policy = match (v.conversation.topic_muted, v.conversation.channel_muted) {
        (false, _) => VisibilityPolicy::Muted,
        (true, true) => VisibilityPolicy::Unmuted,
        (true, false) => VisibilityPolicy::None,
    };
    Some(UiAction::SetTopicVisibility {
        channel_id: *channel_id,
        topic: topic.clone(),
        policy,
    })
}
