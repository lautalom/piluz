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

use crate::channel_view::{parent_channel, topic_key};
use rune::{Key, KeyEvent, Tx};
use zmodel::{ActiveView, ConversationKey, MessageId, UiAction, VisibilityPolicy};

use crate::channel_browser::cancel_leave;
use crate::channel_list::escape_channel_filter;
use crate::composer::{ComposerMode, autocomplete_key, close_emoji_picker, focus_body};
use crate::dm_inbox::DM_INBOX_SEARCH;
use crate::forward;
use crate::i18n::{KEYS, Tr, t};
use crate::message_menu::react_to;
use crate::org_switcher::toggle_org_switcher;
use crate::state::{
    FONT_SIZE_DEFAULT, FONT_SIZE_STEP, HasViewState, MESSAGE_LIST, MessageRow, PiluzViewState,
};
use crate::view::{cancel_remove, go_to_conversation, leave_for};

const SETTINGS_KEY: &str = ",";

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
    /// `Ctrl+Shift+M`, with the localized names of Ctrl and Shift.
    Mcp,
    Command(&'static str),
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
    Arrow(ArrowKey),
    Escape,
}

#[derive(Clone, Copy)]
pub(crate) enum ArrowKey {
    Down,
    Up,
    Left,
    Right,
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
        ShortcutKeys::Mcp,
        rune_i18n::Key::named(KEYS, "shortcut.mcp"),
    ),
    (
        ShortcutKeys::Command("K"),
        rune_i18n::Key::named(KEYS, "jump.title"),
    ),
    (
        ShortcutKeys::Command(SETTINGS_KEY),
        rune_i18n::Key::named(KEYS, "settings.title"),
    ),
    (
        ShortcutKeys::Command("= / - / 0"),
        rune_i18n::Key::named(KEYS, "settings.font_size"),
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
        ShortcutKeys::Literal("n"),
        rune_i18n::Key::named(KEYS, "shortcut.next_unread"),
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
        ShortcutKeys::LetterOr("l", ArrowKey::Right),
        rune_i18n::Key::named(KEYS, "shortcut.open_selected"),
    ),
    (
        ShortcutKeys::LetterOr("h", ArrowKey::Left),
        rune_i18n::Key::named(KEYS, "shortcut.back_to_channel"),
    ),
    (
        ShortcutKeys::Literal("r"),
        rune_i18n::Key::named(KEYS, "shortcut.reply"),
    ),
    (
        ShortcutKeys::Literal(">"),
        rune_i18n::Key::named(KEYS, "message.quote_label"),
    ),
    (
        ShortcutKeys::Literal("+"),
        rune_i18n::Key::named(KEYS, "message.react"),
    ),
    (
        ShortcutKeys::Literal("s"),
        rune_i18n::Key::named(KEYS, "message.star"),
    ),
    (
        ShortcutKeys::Literal("e"),
        rune_i18n::Key::named(KEYS, "message.edit_label"),
    ),
    (
        ShortcutKeys::Arrow(ArrowKey::Up),
        rune_i18n::Key::named(KEYS, "shortcut.edit_last"),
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

fn font_size_chord(v: &PiluzViewState, ev: &KeyEvent) -> Option<u16> {
    if ev.mods.alt {
        return None;
    }
    let current = v
        .shared
        .prefs
        .font_size_percent
        .unwrap_or(FONT_SIZE_DEFAULT);
    if ev.is_command('=') || ev.is_command('+') {
        Some(current.saturating_add(FONT_SIZE_STEP))
    } else if ev.is_command('-') {
        Some(current.saturating_sub(FONT_SIZE_STEP))
    } else {
        ev.is_command('0').then_some(FONT_SIZE_DEFAULT)
    }
}

pub(crate) fn settings_chord(tr: Tr) -> String {
    command_chord(tr, SETTINGS_KEY)
}

pub(crate) fn command_chord(tr: Tr, key: &str) -> String {
    t!(
        tr,
        "key.ctrl_n",
        modifier = modifier_name(tr, cfg!(target_os = "macos")),
        n = key
    )
}

pub(crate) fn select_account(v: &mut PiluzViewState, index: usize) -> bool {
    let Some(org) = v.organizations.get(index) else {
        return false;
    };
    let id = org.account_id.clone();
    v.close_login();
    v.close_dialogs();
    v.close_remove_question();
    v.push_action(UiAction::SelectAccount(id));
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
    if v.channel_browser().is_some() {
        if !cancel_leave(v, tx) {
            v.close_overlay();
        }
        return true;
    }
    if v.overlay.is_some() {
        v.close_overlay();
        return true;
    }
    if v.mcp_hover_open {
        v.mcp_hover_open = false;
        return true;
    }
    if crate::login::close_info(v, tx) {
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
        v.push_action(UiAction::CancelEditMessage);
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
            v.push_action(UiAction::ClearSearch);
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
    if crate::mcp_status::is_mcp_chord(ev) && v.status.has_accounts && !v.login.open {
        crate::mcp_status::toggle_mcp_panel(v, tx, true);
        return Some(true);
    }
    let plain_command = !(ev.mods.alt || ev.mods.shift);
    if plain_command && ev.is_command(',') {
        v.open_settings();
        return Some(true);
    }
    if plain_command && ev.is_command('k') {
        return Some(forward::open_jump(v, tx));
    }
    if let Some(percent) = font_size_chord(v, ev) {
        v.choose_font_size(percent);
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
    autocomplete_key(v, ev) || (ev.key == Key::Up && edit_last_message(v, ev, tx))
}

fn edit_last_message(v: &mut PiluzViewState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let in_empty_reply = v.composer.body.focused
        && v.composer.body.text.is_empty()
        && matches!(v.composer.mode, Some(ComposerMode::Reply(_)));
    if has_command_mods(ev)
        || ev.mods.shift
        || !in_empty_reply
        || v.emoji_picker.is_some()
        || v.edit_box_shown()
        || v.conversation.detached
    {
        return false;
    }
    let own = |m: &&MessageRow| m.is_mine && !m.is_foreign();
    let Some(last) = v.conversation.messages.iter().rev().find(own) else {
        return false;
    };
    let id = last.id;
    scroll_to_message(last, tx);
    begin_edit(v, id, tx);
    true
}

pub(crate) fn begin_edit(v: &mut PiluzViewState, id: MessageId, tx: &mut Tx) {
    v.push_action(UiAction::BeginEditMessage(id));
    // Any key pressed while the text loads drops this request, so `app` asks again when
    // `take_focus_edit_input` says the box has opened.
    tx.focus_when_shown(EDIT_INPUT, false);
}

fn move_selection(v: &mut PiluzViewState, delta: isize, tx: &mut Tx) {
    v.move_message_selection(delta);
    let messages = &v.conversation.messages;
    if v.open_channel_view().is_some() {
        if let Some(m) = v.selected_message_index.and_then(|i| messages.get(i))
            && let ConversationKey::ChannelTopic { topic, .. } = &m.conversation
        {
            tx.scroll_into_view_in(MESSAGE_LIST, topic_key(topic));
        }
        return;
    }
    match v.selected_message_index {
        Some(i) if i + 1 == messages.len() => tx.scroll_to_bottom(MESSAGE_LIST),
        Some(i) => {
            if let Some(m) = messages.get(i) {
                scroll_to_message(m, tx);
            }
        }
        None => {}
    }
}

fn scroll_to_message(m: &MessageRow, tx: &mut Tx) {
    tx.release_stick_bottom(MESSAGE_LIST);
    tx.scroll_into_view_in(MESSAGE_LIST, m.list_key());
}

fn act_on_selected_message(v: &mut PiluzViewState, key: &str, tx: &mut Tx) -> bool {
    // The compact list shows too little of a message to act on it.
    if v.sidebar_covers_conversation() || v.lists_compactly() {
        return false;
    }
    let selected = v.selected_message_index;
    let Some(m) = selected
        .and_then(|i| v.conversation.messages.get(i))
        .filter(|m| !m.is_foreign())
    else {
        return false;
    };
    let (id, is_mine) = (m.id, m.is_mine);
    match key {
        "s" => v.push_action(UiAction::ToggleStar(id)),
        "e" if is_mine => begin_edit(v, id, tx),
        "+" => react_to(v, id, tx),
        ">" if v.quote_message(id) => focus_body(tx),
        _ => return false,
    }
    true
}

fn open_next_unread(v: &mut PiluzViewState) {
    let open = v.conversation.key.as_ref();
    let at = v
        .unread_rows
        .iter()
        .position(|row| Some(&row.conversation) == open);
    let after_open = at.map_or(0, |i| i + 1);
    let next = v
        .unread_rows
        .iter()
        .cycle()
        .skip(after_open)
        .take(v.unread_rows.len())
        .map(|row| &row.conversation)
        .find(|key| Some(*key) != open)
        .cloned();
    if let Some(key) = next {
        go_to_conversation(v, key);
    }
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
    let in_dialog = v
        .overlay
        .as_ref()
        .is_some_and(crate::overlay::ActiveOverlay::blocks_single_key_shortcuts);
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
        Key::Down if !ev.mods.shift => move_selection(v, 1, tx),
        Key::Up if !ev.mods.shift => move_selection(v, -1, tx),
        Key::Left if !ev.mods.shift => return go_back_to_channel(v),
        Key::Right | Key::Enter if !ev.mods.shift => return open_selected_conversation(v),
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
        "j" => move_selection(v, 1, tx),
        "k" => move_selection(v, -1, tx),
        "h" => return go_back_to_channel(v),
        "l" => return open_selected_conversation(v),
        "n" => open_next_unread(v),
        "s" | "e" | "+" | ">" => return act_on_selected_message(v, key, tx),
        "r" => reply(v, tx),
        "c" => return new_topic(v, tx),
        // With Caps Lock on, `m` alone arrives as `M` too.
        "M" if shift => {
            let Some(action) = topic_mute_action(v) else {
                return false;
            };
            v.push_action(action);
        }
        "?" => v.toggle_shortcuts_help(),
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
    v.push_action(UiAction::OpenView(view));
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

/// In a Topic whose Channel the user belongs to, goes back to the Channel's view.
fn go_back_to_channel(v: &mut PiluzViewState) -> bool {
    let Some((channel_id, _, _)) = parent_channel(v) else {
        return false;
    };
    open_view(v, ActiveView::Channel(channel_id));
    true
}

/// In a feed or the view of a Channel with a selected message, opens that message's Conversation.
fn open_selected_conversation(v: &mut PiluzViewState) -> bool {
    if !(v.is_feed_view() || v.open_channel_view().is_some()) {
        return false;
    }
    let Some(m) = v
        .selected_message_index
        .and_then(|i| v.conversation.messages.get(i))
    else {
        return false;
    };
    let open = m.open_action();
    leave_for(v, open);
    true
}

/// In a feed or the view of a Channel with a selected message, opens that message's Conversation;
/// otherwise focuses the composer.
fn reply(v: &mut PiluzViewState, tx: &mut Tx) {
    if open_selected_conversation(v) {
        return;
    }
    let covered = uncover_conversation(v);
    if covered {
        tx.focus_when_shown_in("composer", "body", true);
    } else {
        tx.focus_in("composer", "body", true);
    }
}

/// Starts a new Topic in the open Channel, or in the open Conversation's.
pub(crate) fn new_topic(v: &mut PiluzViewState, tx: &mut Tx) -> bool {
    let in_topic = match &v.conversation.key {
        Some(ConversationKey::ChannelTopic { channel_id, .. }) => Some(*channel_id),
        _ => None,
    };
    let Some(channel_id) = in_topic.or(v.open_channel_view()) else {
        return false;
    };
    let Some(name) = v.channel_name(channel_id).map(str::to_owned) else {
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
