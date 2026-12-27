//! The virtual views: the sidebar's view rows, the Unread list, the feed views' status
//! and Conversation badges, the search field, and the shortcuts help overlay.

use rune::{
    Align, Color, Direction, El, Key, KeyEvent, ScrollSpec, TextEdit, Tx, col, el, row, text,
    text_input,
};
use zmodel::{ActiveView, UiAction};

use crate::composer::action_button;
use crate::i18n::{Tr, t};
use crate::org_switcher::toggle_org_switcher;
use crate::shortcuts::{
    self, ArrowKey, SEARCH_INPUT, SHORTCUTS, ShortcutAction, ShortcutKeys, account_chord,
    is_switcher_chord, modifier_name, select_account,
};
use crate::state::{HasViewState, MessageRow, PiluzViewState, UnreadRow};
use crate::theme::{BODY, HEADING, MONO, Palette, SMALL, TITLE};
use crate::view::{leave_for, open_conversation, push_action, unread_badge, with_unread};

/// One of the view rows. `a11y` is its accessible name: `label`, then what `badge`
/// counts.
fn view_row<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    key: &'static str,
    label: &'static str,
    a11y: String,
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
        .label(a11y)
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

/// `name`, followed by a count of messages, read or not, when there are any.
fn with_messages(tr: Tr, name: &str, count: usize) -> String {
    if count == 0 {
        name.to_owned()
    } else {
        format!("{name}, {}", t!(tr, "count.messages", count = count))
    }
}

/// The view rows, at the top of the sidebar once an Organization exists.
pub(crate) fn views_section<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> Vec<El> {
    if !v.status.has_accounts {
        return Vec::new();
    }
    let s = &v.sidebar;
    let tr = v.tr();
    let (inbox, unread) = (t!(tr, "view.inbox"), t!(tr, "view.unread"));
    let feed = t!(tr, "view.feed");
    let (mentions, starred) = (t!(tr, "view.mentions"), t!(tr, "view.starred"));
    vec![
        view_row::<S>(
            p,
            v,
            "view-inbox",
            inbox,
            with_unread(tr, inbox, s.dm_unread),
            ActiveView::Inbox { selected: None },
            s.dm_unread,
        ),
        view_row::<S>(
            p,
            v,
            "view-unread",
            unread,
            with_messages(tr, unread, s.unread_count),
            ActiveView::Unread,
            s.unread_count,
        ),
        view_row::<S>(
            p,
            v,
            "view-feed",
            feed,
            feed.to_owned(),
            ActiveView::CombinedFeed,
            0,
        ),
        view_row::<S>(
            p,
            v,
            "view-mentions",
            mentions,
            with_unread(tr, mentions, s.mention_count),
            ActiveView::Mentions,
            s.mention_count,
        ),
        view_row::<S>(
            p,
            v,
            "view-starred",
            starred,
            with_messages(tr, starred, s.starred_count),
            ActiveView::Starred,
            s.starred_count,
        ),
    ]
}

/// What the `@` marker of a row in the Unread view means, when it shows.
fn mention_text(tr: Tr, row: &UnreadRow) -> Option<(&'static str, &'static str)> {
    if row.has_mention {
        Some(("@", t!(tr, "inbox.mentions_you")))
    } else if row.has_wildcard_mention {
        Some(("@all", t!(tr, "inbox.mentions_all")))
    } else {
        None
    }
}

fn mention_marker(p: &Palette, tr: Tr, row: &UnreadRow) -> Option<El> {
    let (glyph, _) = mention_text(tr, row)?;
    // The row's accessible name says who is mentioned, so the marker is decoration.
    Some(
        el().key("mention")
            .a11y_hidden()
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

fn unread_row<S: HasViewState>(p: &Palette, tr: Tr, i: usize, r: &UnreadRow) -> El {
    let key = r.conversation.clone();
    let mut label = with_unread(tr, &r.label, r.unread);
    if let Some((_, mention)) = mention_text(tr, r) {
        label.push_str(", ");
        label.push_str(mention);
    }
    let open = row()
        .key("open")
        .role("button")
        .label(label)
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
                .dir(Direction::Auto)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
        .children(mention_marker(p, tr, r))
        .children(unread_badge(p, r.unread));
    row()
        .key(format!("unread-{i}"))
        .w_full()
        .gap(8.0)
        .center_y()
        .child(open)
        .child(
            action_button(
                p,
                "mark-read",
                t!(tr, "sidebar.mark_read"),
                &crate::view::name_for(t!(tr, "sidebar.mark_read"), &r.label),
            )
            .on_press(push_action::<S>(UiAction::MarkConversationRead(key))),
        )
}

/// The Unread view: one row per Conversation with unread messages, or "All caught up".
pub(crate) fn unread_view<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    if v.unread_rows.is_empty() {
        return pane_message(
            p,
            "unread-empty",
            t!(tr, "inbox.caught_up"),
            t!(tr, "inbox.no_unread"),
        );
    }
    col()
        .key("unread")
        .role("list")
        .label(t!(tr, "inbox.list"))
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
            v.unread_rows
                .iter()
                .enumerate()
                .map(|(i, r)| unread_row::<S>(p, tr, i, r)),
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

/// The message pane of a feed view with no messages: loading, failed, or empty.
pub(crate) fn feed_empty(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    if v.feed_loading {
        return text(t!(tr, "feed.loading"))
            .key("feed-loading")
            .role("status")
            .font(BODY)
            .color(p.text_muted)
            .padding(20.0);
    }
    if v.conversation.load_failed {
        // Nothing is known to be missing or absent, so none of the texts below fits.
        return pane_message(
            p,
            "feed-failed",
            t!(tr, "fetch.messages_failed"),
            t!(tr, "feed.empty"),
        );
    }
    let body = match &v.active_view {
        Some(ActiveView::Starred) => t!(tr, "feed.starred_empty"),
        Some(ActiveView::Mentions) => t!(tr, "feed.mentions_empty"),
        _ if v.search_ignored_operators && v.search_has_no_words => {
            t!(tr, "feed.search_filters_only_empty")
        }
        Some(ActiveView::Search { .. } | ActiveView::AllOrganizationsSearch { .. }) => {
            t!(tr, "feed.search_empty")
        }
        _ => t!(tr, "feed.empty"),
    };
    pane_message(p, "feed-empty", t!(tr, "feed.no_messages"), body)
}

/// The badge over search results that come from the local cache: an offline search, or a search of
/// all Organizations, which never asks a server.
pub(crate) fn local_search_badge(p: &Palette, v: &PiluzViewState) -> Option<El> {
    let tr = v.tr();
    let label = if v.shows_all_orgs_search() {
        t!(tr, "feed.all_orgs_search")
    } else if v.search_is_local {
        t!(tr, "feed.local_search")
    } else {
        return None;
    };
    Some(
        row()
            .key("search-local")
            .role("status")
            .label(label)
            .h(24.0)
            .mx(20.0)
            .mt(8.0)
            .px(10.0)
            .center_y()
            .radius(12.0)
            .fill(p.warning.alpha(0.15))
            .child(
                text(label)
                    .key("text")
                    .font(SMALL)
                    .color(p.text)
                    .min_w(0.0)
                    .truncate()
                    .a11y_hidden(),
            ),
    )
}

/// What the badge over local search results leaves out, on lines of their own: that filters such as
/// `channel:` were ignored, and the Organizations whose cache could not be read.
pub(crate) fn local_search_notes(p: &Palette, v: &PiluzViewState) -> Vec<El> {
    let tr = v.tr();
    let note = |key: &'static str, s: String, color: Color| {
        row()
            .key(key)
            .role("status")
            .label(s.clone())
            .w_full()
            .px(20.0)
            .pt(6.0)
            .child(
                text(s)
                    .key("text")
                    .font(SMALL)
                    .color(color)
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap()
                    .a11y_hidden(),
            )
    };
    // Without words there is nothing to find, and the empty pane says why.
    let filtered = !v.search_has_no_words || !v.conversation.messages.is_empty();
    let ignored = (v.search_ignored_operators && filtered).then(|| {
        note(
            "search-filters-ignored",
            t!(tr, "feed.search_filters_ignored").to_owned(),
            p.text_muted,
        )
    });
    let skipped = (!v.all_org_skipped.is_empty()).then(|| {
        let names = v.all_org_skipped.join(", ");
        note(
            "search-skipped",
            t!(tr, "feed.all_orgs_skipped", names = names),
            p.text,
        )
    });
    ignored.into_iter().chain(skipped).collect()
}

/// The "All organizations" toggle above search results, when there is more than one Organization.
pub(crate) fn search_scope<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> Option<El> {
    let tr = v.tr();
    v.offers_search_scope().then(|| {
        row().key("search-scope").px(20.0).pt(8.0).child(
            toggle_button(
                p,
                "search-all-orgs",
                t!(tr, "search.all_orgs"),
                v.shows_all_orgs_search(),
            )
            .help(t!(tr, "search.all_orgs_help"))
            .on_press(|s: &mut S| s.view_state_mut().toggle_search_scope()),
        )
    })
}

/// The clickable [`MessageRow::conversation_label`] above a feed message. It opens the
/// Conversation in the Organization the message belongs to. On another Organization's row, which is
/// read-only, its tooltip says so.
pub(crate) fn conversation_badge<S: HasViewState>(
    p: &Palette,
    tr: Tr,
    m: &MessageRow,
    surface: Color,
) -> El {
    let open = m.open_action();
    let foreign = m.origin.as_ref().filter(|o| o.foreign);
    let help = foreign.map(|o| t!(tr, "feed.open_in_org", org = o.organization));
    // Another Organization's label starts with its name, which is drawn on its own.
    let split = foreign.and_then(|o| {
        let rest = m.conversation_label.strip_prefix(&o.organization)?;
        Some((o.organization.clone(), rest.strip_prefix(" · ")?.to_owned()))
    });
    let (organization, shown) = match split {
        Some((organization, shown)) => (Some(organization), shown),
        None => (None, m.conversation_label.clone()),
    };
    let label = match &organization {
        Some(organization) => format!("{organization}, {shown}"),
        None => shown.clone(),
    };
    let organization = organization.map(|organization| {
        text(organization)
            .key("organization")
            .font(SMALL)
            .color(p.text)
            .shrink()
            .min_w(0.0)
            .truncate()
            .a11y_hidden()
    });
    row().key("conversation-badge").child(
        // An empty help text draws no tooltip.
        row()
            .key("open")
            .help(help.unwrap_or_default())
            .role("link")
            .label(label)
            .h(24.0)
            .min_w(24.0)
            .shrink()
            .max_w_full()
            .px(8.0)
            .gap(8.0)
            .radius(12.0)
            .center()
            .fill(surface)
            .hover(p.hairline)
            .on_press(move |s: &mut S| leave_for(s.view_state_mut(), open.clone()))
            .children(organization)
            .child(
                text(shown)
                    .key("text")
                    .font(SMALL)
                    .color(p.text_muted)
                    .shrink()
                    .min_w(0.0)
                    .truncate()
                    .a11y_hidden(),
            ),
    )
}

fn search_text<S: HasViewState>(s: &mut S) -> &mut TextEdit {
    &mut s.view_state_mut().search
}

/// Return searches in the scope of the search on screen, a blank query leaves search.
fn submit_search<S: HasViewState>(s: &mut S, _tx: &mut Tx) {
    let v = s.view_state_mut();
    let query = v.search.text.trim().to_owned();
    let action = if query.is_empty() {
        UiAction::ClearSearch
    } else {
        v.search_action(query)
    };
    v.pending_actions.push(action);
}

/// The search field with its clear button. The header sets its width.
pub(crate) fn search_bar<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let clear = (!v.search.text.is_empty()).then(|| {
        action_button(p, "search-clear", "×", t!(tr, "search.clear")).on_press(|s: &mut S| {
            let v = s.view_state_mut();
            v.search.replace_text(String::new());
            v.pending_actions.push(UiAction::ClearSearch);
        })
    });
    row()
        .key("search")
        .role("search")
        .label(t!(tr, "search.label"))
        .gap(4.0)
        .center_y()
        .child(
            text_input(&v.search, BODY)
                .key(SEARCH_INPUT)
                .single_line()
                .label(t!(tr, "search.label"))
                .placeholder(t!(tr, "search.placeholder"), p.text_faint)
                .help(t!(tr, "search.help"))
                .dir(Direction::Auto)
                .color(p.text)
                .grow(1.0)
                .min_w(0.0)
                .h(30.0)
                .px(8.0)
                .align_y(Align::Center)
                .radius(6.0)
                .fill(p.raised)
                .border(1.0, Color::TRANSPARENT)
                .focus_border(p.accent)
                .on_edit(search_text::<S>)
                .on_submit(submit_search::<S>),
        )
        .children(clear)
}

/// A toggle button in the pane header, filled while on. In a header too narrow for every
/// control it is the one that gives way: its text truncates, its accessible name does not.
pub(crate) fn toggle_button(p: &Palette, key: &'static str, label: &str, on: bool) -> El {
    let (fill, ink) = if on {
        (p.accent.alpha(0.2), p.text)
    } else {
        (p.raised, p.text_muted)
    };
    el().key(key)
        .role("button")
        .label(label.to_owned())
        .checked(on)
        .shrink()
        .min_w(48.0)
        .h(24.0)
        .px(8.0)
        .radius(6.0)
        .center()
        .fill(fill)
        .hover(p.hairline)
        .child(
            text(label.to_owned())
                .key("text")
                .font(SMALL)
                .color(ink)
                .min_w(0.0)
                .max_w_full()
                .truncate()
                .a11y_hidden(),
        )
}

/// Escape and `?` close the help overlay. It is the topmost key layer while open.
fn help_key<S: HasViewState>(s: &mut S, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if let Some(index) = account_chord(ev) {
        return select_account(s.view_state_mut(), index);
    }
    if is_switcher_chord(ev) {
        toggle_org_switcher(s.view_state_mut(), tx, true);
        return true;
    }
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

fn shortcut_keys(tr: Tr, keys: ShortcutKeys) -> String {
    match keys {
        ShortcutKeys::Literal(s) => s.to_owned(),
        ShortcutKeys::OrgChord => t!(
            tr,
            "key.org_chord",
            modifier = modifier_name(tr, cfg!(target_os = "macos"))
        ),
        ShortcutKeys::Switcher => format!(
            "{} / o",
            t!(
                tr,
                "key.switcher",
                modifier = modifier_name(tr, cfg!(target_os = "macos"))
            )
        ),
        ShortcutKeys::ShiftM => t!(tr, "key.shift_m").to_owned(),
        ShortcutKeys::LetterOr(letter, arrow) => {
            let arrow = match arrow {
                ArrowKey::Down => t!(tr, "key.down"),
                ArrowKey::Up => t!(tr, "key.up"),
            };
            format!("{letter} / {arrow}")
        }
        ShortcutKeys::Escape => t!(tr, "key.escape").to_owned(),
    }
}

fn shortcut_action(tr: Tr, action: ShortcutAction) -> &'static str {
    match action {
        ShortcutAction::SwitchOrg => t!(tr, "shortcut.switch_org"),
        ShortcutAction::OrgSwitcher => t!(tr, "shortcut.org_switcher"),
        ShortcutAction::Inbox => t!(tr, "shortcut.inbox"),
        ShortcutAction::Unread => t!(tr, "shortcut.unread"),
        ShortcutAction::Feed => t!(tr, "shortcut.feed"),
        ShortcutAction::Starred => t!(tr, "shortcut.starred"),
        ShortcutAction::Mentions => t!(tr, "shortcut.mentions"),
        ShortcutAction::Search => t!(tr, "shortcut.search"),
        ShortcutAction::Next => t!(tr, "shortcut.next"),
        ShortcutAction::Previous => t!(tr, "shortcut.previous"),
        ShortcutAction::Reply => t!(tr, "shortcut.reply"),
        ShortcutAction::NewTopic => t!(tr, "shortcut.new_topic"),
        ShortcutAction::Mute => t!(tr, "shortcut.mute"),
        ShortcutAction::Help => t!(tr, "shortcut.help"),
        ShortcutAction::Escape => t!(tr, "shortcut.escape"),
    }
}

/// The keyboard shortcuts overlay.
pub(crate) fn shortcuts_help<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let rows = SHORTCUTS.iter().enumerate().map(|(i, (keys, what))| {
        row()
            .key(format!("shortcut-{i}"))
            .w_full()
            .gap(12.0)
            .center_y()
            .child(
                text(shortcut_keys(tr, *keys))
                    .key("keys")
                    .font(MONO)
                    .color(p.text)
                    .dir(Direction::Ltr)
                    .w(150.0),
            )
            .child(
                text(shortcut_action(tr, *what))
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
                .label(t!(tr, "help.title"))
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
                            text(t!(tr, "help.title"))
                                .key("title")
                                .font(HEADING)
                                .color(p.text),
                        )
                        .child(
                            action_button(
                                p,
                                "close",
                                t!(tr, "help.close"),
                                t!(tr, "help.close_label"),
                            )
                            .on_press(close),
                        ),
                )
                .children(rows),
        )
}
