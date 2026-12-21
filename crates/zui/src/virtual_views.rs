//! The virtual views: the sidebar's VIEWS section, the Inbox list, the feed views' status
//! and Conversation badges, the search field, and the shortcuts help overlay.

use rune::{
    Align, Color, El, Key, KeyEvent, ScrollSpec, TextEdit, Tx, col, el, row, text, text_input,
};
use zmodel::{ActiveView, UiAction};

use crate::composer::action_button;
use crate::shortcuts::{self, SEARCH_INPUT, SHORTCUTS};
use crate::state::{HasViewState, InboxRow, MessageRow, PiluzViewState};
use crate::theme::{BODY, HEADING, MONO, Palette, SMALL, TITLE};
use crate::view::{open_conversation, push_action, section_label, unread_badge};

/// One row of the VIEWS section.
fn view_row<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    key: &'static str,
    label: &'static str,
    view: ActiveView,
    badge: usize,
) -> El {
    let active = match (&v.active_view, &view) {
        (Some(a), b) => std::mem::discriminant(a) == std::mem::discriminant(b),
        (None, _) => false,
    };
    row()
        .key(key)
        .role("button")
        .label(label)
        .checked(active)
        .h(28.0)
        .px(16.0)
        .center_y()
        .justify_between()
        .fill(if active { p.raised } else { p.sidebar })
        .hover(p.raised)
        .on_press(move |s: &mut S| shortcuts::open_view(s.view_state_mut(), view.clone()))
        .child(
            text(label)
                .key("name")
                .font(BODY)
                .color(p.text)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
        .children(unread_badge(p, badge))
}

/// The VIEWS label and rows, shown above CHANNELS once an Organization exists.
pub(crate) fn views_section<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> Vec<El> {
    if !v.status.has_accounts {
        return Vec::new();
    }
    let s = &v.sidebar;
    vec![
        section_label(p, "views-label", "VIEWS"),
        view_row::<S>(
            p,
            v,
            "view-inbox",
            "Inbox",
            ActiveView::Inbox,
            s.inbox_unread,
        ),
        view_row::<S>(
            p,
            v,
            "view-feed",
            "Combined Feed",
            ActiveView::CombinedFeed,
            0,
        ),
        view_row::<S>(
            p,
            v,
            "view-mentions",
            "Mentions",
            ActiveView::Mentions,
            s.mention_count,
        ),
        view_row::<S>(
            p,
            v,
            "view-starred",
            "Starred",
            ActiveView::Starred,
            s.starred_count,
        ),
    ]
}

fn mention_marker(p: &Palette, row: &InboxRow) -> Option<El> {
    let (glyph, help) = if row.has_mention {
        ("@", "Mentions you")
    } else if row.has_wildcard_mention {
        ("@all", "Mentions everyone")
    } else {
        return None;
    };
    Some(
        el().key("mention")
            .role("img")
            .label(help)
            .h(18.0)
            .px(6.0)
            .radius(9.0)
            .center()
            .fill(p.mention_bg)
            .child(
                text(glyph)
                    .key("glyph")
                    .font(SMALL)
                    .color(p.mention_text)
                    .a11y_hidden(),
            ),
    )
}

fn inbox_row<S: HasViewState>(p: &Palette, i: usize, r: &InboxRow) -> El {
    let key = r.conversation.clone();
    let open = row()
        .key("open")
        .role("button")
        .label(r.label.clone())
        .grow(1.0)
        .min_w(0.0)
        .h(32.0)
        .px(12.0)
        .gap(8.0)
        .center_y()
        .radius(6.0)
        .hover(p.raised)
        .on_press(open_conversation::<S>(r.conversation.clone()))
        .child(
            text(r.label.clone())
                .key("label")
                .font(BODY)
                .color(p.text)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
        .children(mention_marker(p, r))
        .children(unread_badge(p, r.unread));
    row()
        .key(format!("inbox-{i}"))
        .w_full()
        .gap(8.0)
        .center_y()
        .child(open)
        .child(
            action_button(p, "mark-read", "Mark read", "Mark Conversation read")
                .on_press(push_action::<S>(UiAction::MarkConversationRead(key))),
        )
}

/// The Inbox: one row per unread Conversation, or "All caught up".
pub(crate) fn inbox_view<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    if v.inbox.is_empty() {
        return pane_message(p, "inbox-empty", "All caught up", "No unread messages.");
    }
    col()
        .key("inbox")
        .role("list")
        .label("Unread Conversations")
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(2.0)
        .children(
            v.inbox
                .iter()
                .enumerate()
                .map(|(i, r)| inbox_row::<S>(p, i, r)),
        )
}

/// A centred title and line of text filling the message pane.
pub(crate) fn pane_message(p: &Palette, key: &'static str, title: &str, body: &str) -> El {
    col()
        .key(key)
        .grow(1.0)
        .min_h(0.0)
        .center()
        .gap(8.0)
        .child(
            text(title.to_owned())
                .key("title")
                .font(TITLE)
                .color(p.text),
        )
        .child(
            text(body.to_owned())
                .key("body")
                .w(360.0)
                .wrap()
                .align(Align::Center)
                .font(BODY)
                .color(p.text_muted),
        )
}

/// The message pane of a feed view with no messages: loading or empty.
pub(crate) fn feed_empty(p: &Palette, v: &PiluzViewState) -> El {
    if v.feed_loading {
        return text("Loading...")
            .key("feed-loading")
            .role("status")
            .font(BODY)
            .color(p.text_muted)
            .padding(20.0);
    }
    let body = match &v.active_view {
        Some(ActiveView::Starred) => "Star a message to keep it here.",
        Some(ActiveView::Mentions) => "Messages that mention you show up here.",
        Some(ActiveView::Search { .. }) => "No messages match this search.",
        _ => "Messages show up here once they load.",
    };
    pane_message(p, "feed-empty", "No messages", body)
}

/// The "Offline search (local cache)" badge over offline search results.
pub(crate) fn local_search_badge(p: &Palette, v: &PiluzViewState) -> Option<El> {
    v.search_is_local.then(|| {
        row()
            .key("search-local")
            .role("status")
            .label("Offline search (local cache)")
            .h(24.0)
            .mx(20.0)
            .mt(8.0)
            .px(10.0)
            .center_y()
            .radius(12.0)
            .fill(p.warning.alpha(0.15))
            .border(1.0, p.warning)
            .child(
                text("Offline search (local cache)")
                    .key("text")
                    .font(SMALL)
                    .color(p.text)
                    .a11y_hidden(),
            )
    })
}

/// The clickable `#channel › topic` or Direct Message label above a feed message.
pub(crate) fn conversation_badge<S: HasViewState>(p: &Palette, m: &MessageRow) -> El {
    row().key("conversation-badge").child(
        el().key("open")
            .role("link")
            .label(format!("Open {}", m.conversation_label))
            .h(20.0)
            .px(8.0)
            .radius(10.0)
            .center()
            .fill(p.raised)
            .hover(p.hairline)
            .on_press(open_conversation::<S>(m.conversation.clone()))
            .child(
                text(m.conversation_label.clone())
                    .key("text")
                    .font(SMALL)
                    .color(p.text_muted)
                    .truncate()
                    .a11y_hidden(),
            ),
    )
}

/// What replaces the composer where there is nothing to reply to.
pub(crate) fn composer_hint(p: &Palette) -> El {
    row()
        .key("composer")
        .role("note")
        .label("Open a Conversation to reply")
        .h(32.0)
        .mx(20.0)
        .mb(12.0)
        .center_y()
        .child(
            text("Open a Conversation to reply")
                .key("hint")
                .font(SMALL)
                .color(p.text_faint)
                .a11y_hidden(),
        )
}

fn search_text<S: HasViewState>(s: &mut S) -> &mut TextEdit {
    &mut s.view_state_mut().search
}

/// Return searches, a blank query leaves search.
fn submit_search<S: HasViewState>(s: &mut S, _tx: &mut Tx) {
    let v = s.view_state_mut();
    let query = v.search.text.trim().to_owned();
    v.pending_actions.push(if query.is_empty() {
        UiAction::ClearSearch
    } else {
        UiAction::Search(query)
    });
}

/// The search field with its clear button.
pub(crate) fn search_bar<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let clear = (!v.search.text.is_empty()).then(|| {
        action_button(p, "search-clear", "×", "Clear search").on_press(|s: &mut S| {
            let v = s.view_state_mut();
            v.search.replace_text(String::new());
            v.pending_actions.push(UiAction::ClearSearch);
        })
    });
    row()
        .key("search")
        .role("search")
        .w(320.0)
        .gap(4.0)
        .center_y()
        .child(
            text_input(&v.search, BODY)
                .key(SEARCH_INPUT)
                .single_line()
                .label("Search messages")
                .placeholder(
                    "Search (channel:, topic:, sender:, is:starred, ...)",
                    p.text_faint,
                )
                .color(p.text)
                .grow(1.0)
                .min_w(0.0)
                .h(30.0)
                .px(8.0)
                .align_y(Align::Center)
                .radius(6.0)
                .fill(p.raised)
                .border(1.0, p.hairline)
                .on_edit(search_text::<S>)
                .on_submit(submit_search::<S>),
        )
        .children(clear)
}

/// A toggle button in the pane header, filled while on.
pub(crate) fn toggle_button(p: &Palette, key: &'static str, label: &str, on: bool) -> El {
    let (fill, ink) = if on {
        (p.accent.alpha(0.2), p.text)
    } else {
        (Color::TRANSPARENT, p.text_muted)
    };
    el().key(key)
        .role("button")
        .label(label.to_owned())
        .checked(on)
        .h(24.0)
        .px(8.0)
        .radius(6.0)
        .center()
        .fill(fill)
        .border(1.0, if on { p.accent } else { p.hairline })
        .hover(p.raised)
        .child(
            text(label.to_owned())
                .key("text")
                .font(SMALL)
                .color(ink)
                .a11y_hidden(),
        )
}

/// Escape and `?` close the help overlay. It is the topmost key layer while open.
fn help_key<S: HasViewState>(s: &mut S, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    let close = match &ev.key {
        Key::Escape => true,
        Key::Text(t) => t == "?",
        _ => false,
    };
    if close {
        s.view_state_mut().show_shortcuts_help = false;
    }
    close
}

/// The keyboard shortcuts overlay.
pub(crate) fn shortcuts_help<S: HasViewState>(p: &Palette) -> El {
    let rows = SHORTCUTS.iter().enumerate().map(|(i, (keys, what))| {
        row()
            .key(format!("shortcut-{i}"))
            .w_full()
            .gap(12.0)
            .center_y()
            .child(text(*keys).key("keys").font(MONO).color(p.text).w(140.0))
            .child(
                text(*what)
                    .key("what")
                    .font(BODY)
                    .color(p.text_muted)
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap(),
            )
    });
    let close = |s: &mut S| s.view_state_mut().show_shortcuts_help = false;
    el().key("shortcuts-backdrop")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .center()
        .fill(Color::BLACK.alpha(0.4))
        .child(
            col()
                .key("shortcuts-help")
                .role("dialog")
                .label("Keyboard shortcuts")
                .modal(true, close)
                .key_layer(help_key::<S>)
                .w(440.0)
                .padding(20.0)
                .gap(8.0)
                .radius(10.0)
                .fill(p.sidebar)
                .border(1.0, p.hairline)
                .child(
                    row()
                        .key("header")
                        .w_full()
                        .center_y()
                        .justify_between()
                        .child(
                            text("Keyboard shortcuts")
                                .key("title")
                                .font(HEADING)
                                .color(p.text),
                        )
                        .child(
                            action_button(p, "close", "Close", "Close shortcuts").on_press(close),
                        ),
                )
                .children(rows),
        )
}
