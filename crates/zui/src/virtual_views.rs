//! The virtual views: the sidebar's view rows, the Unread list, the feed views' status
//! and Conversation badges, the search field, and the shortcuts help overlay.

use rune::{
    Align, Color, Direction, El, Key, KeyEvent, ScrollSpec, TextEdit, Tx, col, el, row, text,
};
use zmodel::{ActiveView, DraftKey, UiAction};

use crate::composer::{action_button, send_chord};
use crate::i18n::{Tr, t};
use crate::shortcuts::{
    self, ArrowKey, SEARCH_INPUT, SHORTCUTS, ShortcutKeys, handle_global_chord, has_command_mods,
    modifier_name,
};
use crate::state::{CachedOrgs, DraftRow, HasViewState, MessageRow, PiluzViewState, UnreadRow};
use crate::theme::{BODY, MONO, Palette, SMALL, TITLE};
use crate::view::{
    dialog_header, go_to_conversation, leave_for, modal_backdrop, modal_card, open_conversation,
    push_action, single_line_input, unread_badge, unsent_mark, with_unread, with_unsent,
};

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
    p.apply_active_row(
        row()
            .key(key)
            .role("button")
            .label(a11y)
            .checked(active)
            .h(28.0)
            .px(16.0)
            .center_y()
            .justify_between(),
        active,
    )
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
    let has_unsent_dm = s.direct_messages.iter().any(|dm| dm.has_unsent);
    let feed = t!(tr, "view.feed");
    let (mentions, starred) = (t!(tr, "view.mentions"), t!(tr, "view.starred"));
    let waiting = v.waiting_drafts().count();
    let drafts = (waiting > 0 || v.active_view == Some(ActiveView::Drafts)).then(|| {
        let name = t!(tr, "view.drafts");
        let label = with_messages(tr, name, waiting);
        view_row::<S>(
            p,
            v,
            "view-drafts",
            name,
            label,
            ActiveView::Drafts,
            waiting,
        )
    });
    let mut rows = vec![
        view_row::<S>(
            p,
            v,
            "view-inbox",
            inbox,
            with_unsent(tr, with_unread(tr, inbox, s.dm_unread), has_unsent_dm),
            ActiveView::Inbox { selected: None },
            s.dm_unread,
        )
        .children(unsent_mark(p, has_unsent_dm)),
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
    ];
    rows.extend(drafts);
    rows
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

fn open_draft<S: HasViewState>(row: &DraftRow) -> impl Fn(&mut S, &mut Tx) + 'static {
    let key = row.key.clone();
    move |s: &mut S, tx: &mut Tx| {
        let v = s.view_state_mut();
        match &key {
            DraftKey::Conversation(conv) => go_to_conversation(v, conv.clone()),
            DraftKey::NewTopic { channel_id } => {
                let channel = v.all_channels.iter().find(|c| c.id == *channel_id);
                let name = channel.map(|c| c.name.clone()).unwrap_or_default();
                v.enter_new_topic(*channel_id, name);
            }
        }
        tx.focus_when_shown_in("composer", "body", false);
    }
}

fn draft_row<S: HasViewState>(p: &Palette, i: usize, r: &DraftRow) -> El {
    let line = |key: &'static str, shown: &str, color: Color| {
        text(shown.to_owned())
            .key(key)
            .font(BODY)
            .color(color)
            .dir(Direction::Auto)
            .w_full()
            .min_w(0.0)
            .truncate()
            .a11y_hidden()
    };
    col()
        .key(format!("draft-{i}"))
        .role("button")
        .label(format!("{}, {}", r.label, r.snippet))
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(8.0)
        .gap(2.0)
        .radius(6.0)
        .hover(p.raised)
        .on_press(open_draft::<S>(r))
        .child(line("label", &r.label, p.text))
        .child(line("snippet", &r.snippet, p.text_muted))
}

pub(crate) fn drafts_view<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    if v.waiting_drafts().next().is_none() {
        return pane_message(
            p,
            "drafts-empty",
            t!(tr, "drafts.none"),
            t!(tr, "drafts.none_hint"),
        );
    }
    let rows = v.waiting_drafts().enumerate();
    col()
        .key("drafts")
        .role("list")
        .label(t!(tr, "view.drafts"))
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(2.0)
        .children(rows.map(|(i, r)| draft_row::<S>(p, i, r)))
}

/// A centred title and line of text filling the message pane.
pub(crate) fn pane_message(p: &Palette, key: &'static str, title: &str, body: &str) -> El {
    col()
        .key(key)
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .px(16.0)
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
                .w_full()
                .max_w(360.0)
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
        _ if v.search_needs_server => t!(tr, "feed.search_filters_only_empty"),
        Some(ActiveView::Search { .. } | ActiveView::AllOrganizationsSearch { .. }) => {
            t!(tr, "feed.search_empty")
        }
        _ => t!(tr, "feed.empty"),
    };
    pane_message(p, "feed-empty", t!(tr, "feed.no_messages"), body)
}

/// The badge over search results that are cached messages because no server answered: those of an
/// offline search, or of some or all Organizations in a search of them all.
pub(crate) fn local_search_badge(p: &Palette, v: &PiluzViewState) -> Option<El> {
    let tr = v.tr();
    let label = match &v.all_org_cached {
        CachedOrgs::All => t!(tr, "feed.all_orgs_search").to_owned(),
        CachedOrgs::Some(names) => {
            t!(tr, "feed.all_orgs_cached", names = names.join(", "))
        }
        CachedOrgs::None if v.search_is_local => t!(tr, "feed.local_search").to_owned(),
        CachedOrgs::None => return None,
    };
    Some(
        row()
            .key("search-local")
            .role("status")
            .label(label.clone())
            .min_h(24.0)
            .mx(20.0)
            .mt(8.0)
            .px(10.0)
            .py(4.0)
            .center_y()
            .radius(12.0)
            .fill(p.warning.alpha(0.15))
            .child(
                text(label)
                    .key("text")
                    .font(SMALL)
                    .color(p.text)
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap()
                    .a11y_hidden(),
            ),
    )
}

/// What the badge over local search results leaves out, on lines of their own: that a filter with an
/// email address was ignored, and the Organizations that could not be searched.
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
    // When there was nothing left to look for, the empty pane says why.
    let ignored = (v.search_ignored_operators && !v.search_needs_server).then(|| {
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
    v.push_action(action);
}

/// The search field with its clear button. The header sets its width.
pub(crate) fn search_bar<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let clear = (!v.search.text.is_empty()).then(|| {
        action_button(p, "search-clear", "×", t!(tr, "search.clear")).on_press(|s: &mut S| {
            let v = s.view_state_mut();
            v.search.replace_text(String::new());
            v.push_action(UiAction::ClearSearch);
        })
    });
    row()
        .key("search")
        .role("search")
        .label(t!(tr, "search.label"))
        .gap(4.0)
        .center_y()
        .child(
            single_line_input(
                p,
                &v.search,
                BODY,
                SEARCH_INPUT,
                t!(tr, "search.label"),
                t!(tr, "search.placeholder"),
            )
            .help(t!(tr, "search.help"))
            .grow(1.0)
            .min_w(0.0)
            .h(30.0)
            .px(8.0)
            .radius(6.0)
            .fill(p.raised)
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

/// Escape, `q`, and `?` close the help overlay. It is the topmost key layer while open.
fn help_key<S: HasViewState>(s: &mut S, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if let Some(handled) = handle_global_chord(s.view_state_mut(), ev, tx) {
        return handled;
    }
    let close = match &ev.key {
        Key::Escape => true,
        Key::Text(t) => {
            t == "?" || (matches!(t.as_str(), "q" | "Q") && !ev.mods.shift && !has_command_mods(ev))
        }
        _ => false,
    };
    if close {
        s.view_state_mut().close_overlay();
    }
    close
}

fn arrow_name(tr: Tr, arrow: ArrowKey) -> &'static str {
    match arrow {
        ArrowKey::Down => t!(tr, "key.down"),
        ArrowKey::Up => t!(tr, "key.up"),
        ArrowKey::Left => t!(tr, "key.left"),
        ArrowKey::Right => t!(tr, "key.right"),
    }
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
        ShortcutKeys::Mcp => crate::mcp_status::mcp_chord(tr),
        ShortcutKeys::Command(key) => shortcuts::command_chord(tr, key),
        ShortcutKeys::Enter => t!(tr, "key.enter").to_owned(),
        ShortcutKeys::SendChord => send_chord(tr),
        ShortcutKeys::ShiftM => t!(tr, "key.shift_m").to_owned(),
        ShortcutKeys::LetterOr(letter, arrow) => {
            format!("{letter} / {}", arrow_name(tr, arrow))
        }
        ShortcutKeys::Arrow(arrow) => arrow_name(tr, arrow).to_owned(),
        ShortcutKeys::CloseHelp => format!("q / {}", t!(tr, "key.escape")),
        ShortcutKeys::Escape => t!(tr, "key.escape").to_owned(),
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
                    .w(150.0),
            )
            .child(
                text(tr.text(*what))
                    .key("what")
                    .font(BODY)
                    .color(p.text_muted)
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap(),
            )
    });
    let close = |s: &mut S| s.view_state_mut().close_overlay();
    modal_backdrop(p, "shortcuts-backdrop").child(
        modal_card(
            p,
            "shortcuts-help",
            t!(tr, "help.title"),
            8.0,
            close,
            help_key::<S>,
        )
        .w(440.0)
        .max_h_frac(0.92)
        .child(dialog_header(
            p,
            t!(tr, "help.title"),
            action_button(p, "close", t!(tr, "help.close"), t!(tr, "help.close_label"))
                .on_press(close),
            false,
        ))
        .child(
            col()
                .key("shortcuts-body")
                .w_full()
                .shrink()
                .min_h(0.0)
                .gap(8.0)
                .scroll(ScrollSpec::default())
                .children(rows),
        ),
    )
}
