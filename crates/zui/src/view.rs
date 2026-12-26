//! The window layout: Organization rail, sidebar, Conversation pane, and status bar.

use std::borrow::Cow;
use std::time::{SystemTime, UNIX_EPOCH};

use rune::{
    Align, Color, Cx, Direction, El, GrowthSpec, LocalTime, ScrollSpec, SurfaceFit, TextEdit, Tx,
    VisibleRows, col, el, row, text, text_input,
};
use rune_i18n::{DateSkeleton, TimeZone};
use zmodel::{ActiveView, ConversationKey, UiAction};

use crate::composer::{self, ComposerMode, EmojiPickerTarget, action_button};
use crate::dm_inbox::{beside_width, dm_inbox, presence_dot, with_presence};
use crate::dm_picker;
use crate::i18n::{Tr, t};

use crate::login::login_view;
use crate::render_doc::{decode_unicode_emoji, render_doc};
use crate::shortcuts;
use crate::state::{
    ChannelRow, HasViewState, MessageRow, OrgRailItem, PersonRow, PiluzViewState, ReactionPill,
    UpdateInstall, UpdateNotice, display_topic, view_title,
};
use crate::theme::{
    self, BODY, COMPACT_HEADER, HEADER_HEIGHT, HEADING, MONOGRAM, NARROW_WINDOW, Palette,
    RAIL_WIDTH, SECTION, SIDEBAR_WIDTH, SMALL, STATUS_HEIGHT, TITLE,
};
use crate::virtual_views::{
    composer_hint, conversation_badge, feed_empty, local_search_badge, local_search_notes,
    search_bar, search_scope, shortcuts_help, toggle_button, unread_view, views_section,
};
use crate::widget::widget_card;

/// Estimated message row height for rows the virtual list has not measured yet.
const ESTIMATED_ROW: f32 = 72.0;

/// Root view for the main window. Works with any host state that holds a [`PiluzViewState`].
///
/// Every pressable control is a Tab stop and presses on Space or Return, as on the web, so the
/// whole window works from the keyboard (WCAG 2.1.1).
pub fn view<S: HasViewState>(state: &S, cx: &mut Cx<S>) -> El {
    cx.web_focus();
    cx.press_on_return();
    let v = state.view_state();
    let p = theme::dark();
    let width = cx.window_width();
    let narrow = width < NARROW_WINDOW;
    let sidebar_shown = v.sidebar_open.unwrap_or(!narrow);
    let panes = row()
        .key("panes")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(org_rail::<S>(&p, v, sidebar_shown, narrow));
    let panes = if v.login.open {
        panes.child(login_view::<S>(&p, v))
    } else if narrow && sidebar_shown {
        panes.child(sidebar::<S>(&p, v).grow(1.0))
    } else {
        let main_width = width - beside_width(sidebar_shown);
        panes
            .children(sidebar_shown.then(|| sidebar::<S>(&p, v)))
            .child(match &v.active_view {
                Some(ActiveView::Inbox { .. }) => dm_inbox::<S>(&p, v, main_width),
                _ => conversation::<S>(&p, v, main_width < COMPACT_HEADER),
            })
    };
    let help = v.show_shortcuts_help.then(|| shortcuts_help::<S>(&p, v));
    let picker = dm_picker::dm_picker::<S>(&p, v);
    col()
        .key("window")
        .role("window")
        .label(t!(v.tr(), "app.name"))
        .dir(if v.is_rtl() {
            Direction::Rtl
        } else {
            Direction::Ltr
        })
        .lang(v.effective_locale())
        .w_full()
        .h_full()
        .fill(p.window)
        // The view reads the width itself, so noting it here redraws nothing.
        .on_layout_tx(|s: &mut S, [_, _, width, _], tx| {
            let v = s.view_state_mut();
            v.narrow_window = width < NARROW_WINDOW;
            v.window_width = width;
            tx.live_only();
        })
        .on_key_preview(shortcuts::preview_key::<S>)
        .key_layer(shortcuts::layer_key::<S>)
        .child(panes)
        .children(update_error::<S>(&p, v))
        .child(status_bar::<S>(&p, v))
        .children(picker)
        .children(help)
}

pub(crate) fn push_action<S: HasViewState>(action: UiAction) -> impl Fn(&mut S) + 'static {
    move |s: &mut S| s.view_state_mut().pending_actions.push(action.clone())
}

/// Opens `key` from the sidebar. A new Topic in progress goes back to a reply, even when `key`
/// is already the open Conversation.
pub(crate) fn open_conversation<S: HasViewState>(
    key: ConversationKey,
) -> impl Fn(&mut S) + 'static {
    move |s: &mut S| go_to_conversation(s.view_state_mut(), key.clone())
}

/// Queues opening `key`, leaving a new Topic in progress.
pub(crate) fn go_to_conversation(v: &mut PiluzViewState, key: ConversationKey) {
    leave_for(v, UiAction::OpenConversation(key));
}

/// Queues `open`, which shows a Conversation, leaving a new Topic in progress.
pub(crate) fn leave_for(v: &mut PiluzViewState, open: UiAction) {
    if matches!(v.composer.mode, Some(ComposerMode::NewTopic { .. })) {
        v.leave_new_topic();
    }
    v.leave_sidebar();
    v.pending_actions.push(open);
}

/// A control's accessible name: its visible text first (WCAG 2.5.3, label in name), then what it
/// acts on. A leading `+` drawn as an icon is left out.
pub(crate) fn name_for(visible: &str, target: &str) -> String {
    format!("{}, {target}", visible.trim_start_matches(['+', ' ']))
}

/// `name`, followed by its unread count when there is one: the accessible name of a sidebar row
/// whose badge is hidden from assistive technology.
pub(crate) fn with_unread(tr: Tr, name: &str, unread: usize) -> String {
    if unread == 0 {
        name.to_owned()
    } else {
        format!("{name}, {}", t!(tr, "count.unread", count = unread))
    }
}

/// `#rrggbb` as a colour; anything else is `None`.
pub(crate) fn parse_hex_color(value: &str) -> Option<Color> {
    let hex = value.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(hex, 16).ok().map(Color::srgb)
}

/// The current time in Unix seconds.
pub(crate) fn current_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

/// `epoch_ms` on the clock and calendar of `tz`.
pub(crate) fn civil_time(epoch_ms: i64, tz: TimeZone) -> LocalTime {
    match tz {
        TimeZone::Local => LocalTime::at(epoch_ms),
        TimeZone::Utc => LocalTime::at_offset(epoch_ms, 0),
        TimeZone::FixedOffset(secs) => LocalTime::at_offset(epoch_ms, secs),
    }
}

/// When a message was sent, for a reader at `now_secs` in `tz`: the time alone for a message
/// from today, with the weekday, month, and day for another day of this year, and with the year
/// for any other year.
pub(crate) fn format_message_time(
    tr: Tr,
    timestamp_secs: i64,
    now_secs: i64,
    tz: TimeZone,
) -> String {
    let sent_ms = timestamp_secs.saturating_mul(1000);
    let sent = civil_time(sent_ms, tz);
    let now = civil_time(now_secs.saturating_mul(1000), tz);
    let skeleton = if sent.year != now.year {
        DateSkeleton::YMMMdJm
    } else if (sent.month, sent.day) != (now.month, now.day) {
        DateSkeleton::MMMEdJm
    } else {
        DateSkeleton::Jm
    };
    tr.date_time(sent_ms, skeleton, tz)
}

fn org_rail<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    sidebar_shown: bool,
    narrow: bool,
) -> El {
    let tr = v.tr();
    let monogram = el()
        .key("monogram")
        .role("img")
        .label(t!(tr, "app.name"))
        .size(40.0, 40.0)
        .radius(12.0)
        .center()
        .fill(p.accent)
        .child(
            text("P")
                .key("letter")
                .font(MONOGRAM)
                .color(p.accent_text)
                .a11y_hidden(),
        );
    let tiles = v.organizations.iter().map(|o| org_tile::<S>(p, v, o));
    let add = el()
        .key("add-org")
        .role("button")
        .label(t!(tr, "rail.add_org"))
        .checked(v.login.open)
        .size(40.0, 40.0)
        .radius(12.0)
        .center()
        .border(1.0, p.hairline)
        .hover(p.raised)
        .on_press(|s: &mut S| {
            let v = s.view_state_mut();
            v.open_login();
            v.login.error = None;
        })
        .child(
            text("+")
                .key("plus")
                .font(TITLE)
                .color(p.text_muted)
                .a11y_hidden(),
        );
    let toggle_sidebar = (!v.login.open).then(|| {
        let bar = |key: &'static str| el().key(key).w(16.0).h(2.0).radius(1.0).fill(p.text_muted);
        col()
            .key("toggle-sidebar")
            .role("button")
            .label(t!(tr, "sidebar.label"))
            .help(t!(tr, "sidebar.label"))
            .expanded(sidebar_shown)
            .size(40.0, 40.0)
            .radius(12.0)
            .gap(3.0)
            .center()
            .hover(p.raised)
            .on_press(move |s: &mut S| {
                let v = s.view_state_mut();
                let show = !sidebar_shown;
                // Going back to what this width shows anyway is no choice to keep, or it would
                // stick at the other width.
                v.sidebar_open = (show == narrow).then_some(show);
                v.confirm_remove = None;
            })
            .child(bar("top"))
            .child(bar("middle"))
            .child(bar("bottom"))
    });
    col()
        .key("org-rail")
        .role("navigation")
        .label(t!(tr, "rail.label"))
        .w(RAIL_WIDTH)
        .h_full()
        .py(12.0)
        .gap(10.0)
        .items_center()
        .fill(p.rail)
        .border_sides([0.0, 1.0, 0.0, 0.0], p.hairline)
        .child(monogram)
        .children(toggle_sidebar)
        .child(el().key("rail-divider").w(24.0).h(1.0).fill(p.hairline))
        // As tall as its tiles until the rail runs out of height. Only the tiles scroll, so the
        // buttons above and below stay in the window.
        .children((!v.organizations.is_empty()).then(|| {
            col()
                .key("org-tiles")
                .w_full()
                .shrink()
                .min_h(0.0)
                // Room for the unread badge, which rises above its tile.
                .py(4.0)
                .gap(10.0)
                .items_center()
                .scroll(ScrollSpec::default())
                .children(tiles)
        }))
        .child(add)
}

/// An Organization's tile: its logo once decoded, else its initials.
fn org_tile<S: HasViewState>(p: &Palette, v: &PiluzViewState, org: &OrgRailItem) -> El {
    let tr = v.tr();
    let id = org.account_id.clone();
    let radius = if org.active { 12.0 } else { 20.0 };
    let face = match v.org_icons.get(&org.account_id) {
        // Its own element, so that rounding the logo does not cut off the badge.
        Some(pixels) => el()
            .key("icon")
            .size(40.0, 40.0)
            .radius(radius)
            .pixels_fit(pixels, SurfaceFit::Fill)
            .a11y_hidden(),
        None => text(org.initials.clone())
            .key("initials")
            .font(HEADING)
            .color(p.text)
            .a11y_hidden(),
    };
    el().key(format!("org-{}", org.account_id))
        .role("button")
        .label(with_unread(tr, &org.name, org.unread))
        .help(org.name.clone())
        .checked(org.active)
        .size(40.0, 40.0)
        .radius(radius)
        .center()
        .fill(if org.active { p.raised } else { p.sidebar })
        .hover(p.hairline)
        .on_press(move |s: &mut S| {
            let v = s.view_state_mut();
            v.close_login();
            v.dm_picker = None;
            v.confirm_remove = None;
            v.pending_actions.push(UiAction::SelectAccount(id.clone()));
        })
        .child(face)
        .children((org.unread > 0).then(|| {
            el().key("unread")
                .absolute(24.0, -4.0)
                .h(16.0)
                .min_w(16.0)
                .px(4.0)
                .radius(8.0)
                .center()
                .fill(p.accent)
                .a11y_hidden()
                .child(
                    text(badge_count(org.unread))
                        .key("count")
                        .font(SMALL)
                        .color(p.accent_text)
                        .a11y_hidden(),
                )
        }))
}

/// A badge count, capped at `99+`.
pub(crate) fn badge_count(n: usize) -> String {
    if n > 99 {
        "99+".to_owned()
    } else {
        n.to_string()
    }
}

pub(crate) fn section_label(p: &Palette, key: &'static str, label: &'static str) -> El {
    text(label)
        .key(key)
        .role("heading")
        .font(SECTION)
        .color(p.text_faint)
        .pl(16.0)
        .pt(14.0)
        .pb(4.0)
}

/// Grey bars standing in for rows that load once an Organization is connected.
fn skeleton_rows(p: &Palette, prefix: &'static str, widths: &[f32]) -> Vec<El> {
    widths
        .iter()
        .enumerate()
        .map(|(i, w)| {
            row()
                .key(format!("{prefix}-{i}"))
                .h(28.0)
                .px(16.0)
                .gap(8.0)
                .center_y()
                .a11y_hidden()
                .child(
                    el().key("dot")
                        .size(10.0, 10.0)
                        .radius(3.0)
                        .fill(p.skeleton),
                )
                .child(el().key("bar").w(*w).h(10.0).radius(5.0).fill(p.skeleton))
        })
        .collect()
}

fn empty_label(p: &Palette, key: &'static str, label: &'static str) -> El {
    text(label)
        .key(key)
        .font(SMALL)
        .color(p.text_faint)
        .px(16.0)
        .py(6.0)
}

/// The unread count at the end of a sidebar or Inbox row. The row's accessible name carries
/// the count (see [`with_unread`]), so the badge is hidden from assistive technology.
pub(crate) fn unread_badge(p: &Palette, count: usize) -> Option<El> {
    (count > 0).then(|| {
        el().key("unread")
            .a11y_hidden()
            .h(18.0)
            .px(6.0)
            .radius(9.0)
            .center()
            .fill(p.raised)
            .child(
                text(count.to_string())
                    .key("count")
                    .font(SMALL)
                    .color(p.text_muted),
            )
    })
}

fn channel_row<S: HasViewState>(p: &Palette, v: &PiluzViewState, ch: &ChannelRow) -> El {
    let tr = v.tr();
    let name_color = if ch.muted { p.text_faint } else { p.text };
    let channel_id = ch.id;
    // Read the UI-local set, not `ch.expanded`: a header click changes the set at once, while
    // the projected row only catches up on the next `sync_from_app_state`.
    let expanded = !v
        .active_account()
        .is_some_and(|a| v.is_channel_collapsed(a, ch.id));
    let topics = expanded
        .then(|| {
            ch.topics.iter().enumerate().map(move |(i, t)| {
                let key = ConversationKey::channel_topic(channel_id, t.name.clone());
                let unread = if t.muted { 0 } else { t.unread };
                let name = display_topic(tr, &t.name);
                row()
                    .key(format!("topic-{i}"))
                    .role("button")
                    .label(with_unread(tr, name, unread))
                    .checked(t.active)
                    .h(24.0)
                    .pl(36.0)
                    .pr(12.0)
                    .center_y()
                    .justify_between()
                    .fill(if t.active { p.raised } else { p.sidebar })
                    .hover(p.raised)
                    .on_press(open_conversation::<S>(key))
                    .child(
                        text(name.to_owned())
                            .key("name")
                            .font(SMALL)
                            .color(if t.active {
                                p.text
                            } else if t.muted {
                                p.text_faint
                            } else {
                                p.text_muted
                            })
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate(),
                    )
                    .children(unread_badge(p, unread))
            })
        })
        .into_iter()
        .flatten();
    let channel_name = ch.name.clone();
    let new_topic = expanded.then(|| {
        row()
            .key("new-topic")
            .role("button")
            .label(name_for(
                t!(tr, "sidebar.new_topic"),
                &format!("#{}", ch.name),
            ))
            .h(24.0)
            .pl(36.0)
            .pr(12.0)
            .center_y()
            .hover(p.raised)
            .on_press(move |s: &mut S| {
                s.view_state_mut()
                    .enter_new_topic(channel_id, channel_name.clone());
            })
            .child(
                text(t!(tr, "sidebar.new_topic"))
                    .key("text")
                    .font(SMALL)
                    .color(p.text_faint)
                    .a11y_hidden(),
            )
    });
    let dot = ch.color.as_deref().and_then(parse_hex_color).map(|c| {
        el().key("color")
            .size(8.0, 8.0)
            .radius(4.0)
            .fill(c)
            .a11y_hidden()
    });
    let mark_read = (ch.unread > 0).then(|| {
        action_button(
            p,
            "mark-read",
            t!(tr, "sidebar.mark_read"),
            &name_for(t!(tr, "sidebar.mark_read"), &format!("#{}", ch.name)),
        )
        .on_press(push_action::<S>(UiAction::MarkChannelRead(channel_id)))
        .mr(8.0)
    });
    // The expand toggle and "Mark read" sit side by side in a plain row: a button inside
    // another button is not reachable on its own by assistive technology.
    let toggle = row()
        .key("toggle")
        .role("button")
        .label(with_unread(tr, &format!("#{}", ch.name), ch.unread))
        .expanded(expanded)
        .h_full()
        .grow(1.0)
        .min_w(0.0)
        .pl(16.0)
        .pr(if mark_read.is_some() { 0.0 } else { 16.0 })
        .gap(8.0)
        .center_y()
        .on_press(move |s: &mut S| s.view_state_mut().toggle_channel(channel_id))
        .children(dot)
        .child(
            text(format!("#{}", ch.name))
                .key("name")
                .font(BODY)
                .color(name_color)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .children(unread_badge(p, ch.unread));
    col()
        .key(format!("channel-{}", ch.id.0))
        .child(
            row()
                .key("header")
                .w_full()
                .h(28.0)
                .gap(8.0)
                .center_y()
                .hover(p.raised)
                .child(toggle)
                .children(mark_read),
        )
        .children(topics)
        .children(new_topic)
}

/// A person in the PEOPLE section. Pressing the row opens the Direct Message with them.
fn person_row<S: HasViewState>(p: &Palette, v: &PiluzViewState, person: &PersonRow) -> El {
    let tr = v.tr();
    let presence = (!v.sidebar.presence_disabled).then_some(person.presence);
    let name = with_presence(tr, &person.full_name, presence);
    row()
        .key(format!("person-{}", person.id.0))
        .role("button")
        .label(with_unread(tr, &name, person.unread))
        .checked(person.active)
        .h(28.0)
        .px(16.0)
        .gap(8.0)
        .center_y()
        .fill(if person.active { p.raised } else { p.sidebar })
        .hover(p.raised)
        .on_press(open_conversation::<S>(person.dm_key.clone()))
        .children(presence.map(|status| presence_dot(p, status)))
        .child(
            text(person.full_name.clone())
                .key("name")
                .font(BODY)
                .color(p.text)
                .dir(Direction::Auto)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .children(unread_badge(p, person.unread))
}

/// Opens the Inbox, whose search finds everyone, when the sidebar does not list all people.
fn more_people<S: HasViewState>(p: &Palette, tr: Tr) -> El {
    let label = t!(tr, "sidebar.more_people");
    row()
        .key("more-people")
        .role("button")
        .label(label)
        .w_full()
        .h(28.0)
        .px(16.0)
        .center_y()
        .hover(p.raised)
        .on_press(|s: &mut S| {
            shortcuts::open_view(s.view_state_mut(), ActiveView::Inbox { selected: None });
        })
        .child(
            text(label)
                .key("text")
                .font(SMALL)
                .color(p.text_muted)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
}

/// Key of the button that asks whether to remove the Organization on screen.
const REMOVE_ORG: &str = "remove-org";
/// Key of the question it asks.
const CONFIRM_REMOVE: &str = "confirm-remove";

/// Takes back the question about removing an Organization. Focus inside it goes back to the
/// button that asked.
pub(crate) fn cancel_remove(v: &mut PiluzViewState, tx: &mut Tx) {
    v.confirm_remove = None;
    if tx.focus_within(CONFIRM_REMOVE) {
        tx.return_focus(REMOVE_ORG, tx.focus_visible());
    }
}

/// The Remove button at the end of the Organization's name.
fn remove_org_button<S: HasViewState>(p: &Palette, tr: Tr, org: &OrgRailItem) -> El {
    let id = org.account_id.clone();
    let remove = t!(tr, "account.remove");
    el().key(REMOVE_ORG)
        .role("button")
        .label(name_for(remove, &org.name))
        .help(t!(tr, "account.remove_hint"))
        .h(24.0)
        .min_w(24.0)
        .px(8.0)
        .radius(6.0)
        .center()
        .hover(p.raised)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            s.view_state_mut().confirm_remove = Some(id.clone());
            // This button makes way for the question. A second press on Return cancels.
            tx.focus("cancel-remove", tx.focus_visible());
        })
        .child(
            text(remove)
                .key("text")
                .font(SMALL)
                .color(p.text_faint)
                .a11y_hidden(),
        )
}

/// Asks whether to remove `org`, under the sidebar's header.
fn confirm_remove_panel<S: HasViewState>(p: &Palette, tr: Tr, org: &OrgRailItem) -> El {
    let id = org.account_id.clone();
    let question = t!(tr, "account.confirm_remove", name = org.name);
    let remove = t!(tr, "account.remove");
    let cancel = t!(tr, "message.cancel");
    col()
        .key(CONFIRM_REMOVE)
        .role("alertdialog")
        .label(question.clone())
        .mx(8.0)
        .my(8.0)
        .gap(6.0)
        .px(10.0)
        .py(8.0)
        .radius(6.0)
        .fill(p.danger.alpha(0.15))
        .border(1.0, p.danger)
        .child(
            text(question)
                .key("question")
                .font(BODY)
                .color(p.text)
                .w_full()
                .wrap_anywhere()
                .a11y_hidden(),
        )
        .child(
            text(t!(tr, "account.confirm_remove_body"))
                .key("body")
                .font(SMALL)
                .color(p.text_muted)
                .w_full()
                .wrap(),
        )
        .child(
            row()
                .key("buttons")
                .w_full()
                .flex_wrap()
                .gap(8.0)
                .child(
                    action_button(
                        p,
                        "confirm-remove-org",
                        remove,
                        &name_for(remove, &org.name),
                    )
                    .on_press(move |s: &mut S| {
                        let v = s.view_state_mut();
                        v.confirm_remove = None;
                        // Typed text names no Account, so it has to be queued before another
                        // one becomes active.
                        v.collect_composer_edits();
                        v.pending_actions.push(UiAction::RemoveAccount(id.clone()));
                    }),
                )
                .child(
                    action_button(
                        p,
                        "cancel-remove",
                        cancel,
                        &name_for(cancel, t!(tr, "account.remove_hint")),
                    )
                    .on_press(|s: &mut S, tx: &mut Tx| cancel_remove(s.view_state_mut(), tx)),
                ),
        )
}

fn sidebar<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let s = &v.sidebar;
    let org = v.organizations.iter().find(|o| o.active);
    let asking = org.filter(|o| v.confirm_remove.as_ref() == Some(&o.account_id));
    let org_name = if s.organization_name.is_empty() {
        t!(tr, "sidebar.no_org").to_owned()
    } else {
        s.organization_name.clone()
    };
    let header = col()
        .key("sidebar-header")
        .h(HEADER_HEIGHT)
        .px(16.0)
        .justify_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], p.hairline)
        .child(
            text(t!(tr, "app.name"))
                .key("app-name")
                .font(TITLE)
                .color(p.text),
        )
        .child(
            row()
                .key("org")
                .w_full()
                .h(24.0)
                .gap(8.0)
                .center_y()
                .child(
                    text(org_name)
                        .key("org-name")
                        .font(SMALL)
                        .color(p.text_muted)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .children(
                    org.filter(|_| asking.is_none())
                        // Its text, not its padding, ends where the header's content does.
                        .map(|o| remove_org_button::<S>(p, tr, o).mr(-8.0)),
                ),
        );

    // Skeleton bars only stand in before any Organization exists; a connected Organization
    // with nothing to list says so.
    let loading = !v.status.has_accounts;
    let channels: Vec<El> = if s.channels.is_empty() {
        if loading {
            skeleton_rows(p, "channel-skeleton", &[120.0, 92.0, 140.0, 76.0, 108.0])
        } else {
            vec![empty_label(
                p,
                "channels-empty",
                t!(tr, "sidebar.no_channels"),
            )]
        }
    } else {
        s.channels
            .iter()
            .map(|c| channel_row::<S>(p, v, c))
            .collect()
    };
    let people: Vec<El> = if s.people.is_empty() {
        if loading {
            skeleton_rows(p, "people-skeleton", &[100.0, 132.0, 84.0])
        } else {
            vec![empty_label(p, "people-empty", t!(tr, "sidebar.no_people"))]
        }
    } else {
        s.people
            .iter()
            .map(|person| person_row::<S>(p, v, person))
            .collect()
    };
    let more = (s.total_people > s.people.len()).then(|| more_people::<S>(p, tr));

    col()
        .key("sidebar")
        .role("navigation")
        .label(t!(tr, "sidebar.label"))
        .w(SIDEBAR_WIDTH)
        .h_full()
        .fill(p.sidebar)
        .border_sides([0.0, 1.0, 0.0, 0.0], p.hairline)
        .child(header)
        .children(asking.map(|o| confirm_remove_panel::<S>(p, tr, o)))
        .child(
            col()
                .key("sidebar-lists")
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .grow(1.0)
                .min_h(0.0)
                .pb(12.0)
                .children(views_section::<S>(p, v))
                .child(section_label(
                    p,
                    "channels-label",
                    t!(tr, "sidebar.channels"),
                ))
                .children(
                    composer::topics_error_banner::<S>(p, v)
                        .map(|banner| col().key("topics-error-row").px(12.0).pb(6.0).child(banner)),
                )
                .children(channels)
                .child(section_label(p, "people-label", t!(tr, "sidebar.people")))
                .children(
                    v.status
                        .has_accounts
                        .then(|| dm_picker::new_dm_button::<S>(p, tr)),
                )
                .children(people)
                .children(more),
        )
}

fn message_actions<S: HasViewState>(p: &Palette, tr: Tr, m: &MessageRow) -> El {
    let id = m.id;
    let star = action_button(
        p,
        "star",
        if m.starred { "★" } else { "☆" },
        if m.starred {
            t!(tr, "message.unstar")
        } else {
            t!(tr, "message.star")
        },
    )
    .checked(m.starred)
    .on_press(push_action::<S>(UiAction::ToggleStar(id)));
    let react = action_button(p, "react", "+", t!(tr, "message.react")).on_press(
        move |s: &mut S, tx: &mut Tx| {
            s.view_state_mut()
                .open_emoji_picker(EmojiPickerTarget::Reaction(id));
            tx.focus_when_shown("emoji-search", false);
        },
    );
    // `AccountState` has no realm message-editing policy yet, so Edit shows on every own
    // message and the server rejects edits it does not allow.
    let edit = m.is_mine.then(|| {
        action_button(
            p,
            "edit",
            t!(tr, "message.edit"),
            t!(tr, "message.edit_label"),
        )
        .on_press(move |s: &mut S, tx: &mut Tx| {
            s.view_state_mut()
                .pending_actions
                .push(UiAction::BeginEditMessage(id));
            // Any key pressed while the text loads drops this request, so `app` asks again when
            // `take_focus_edit_input` says the box has opened.
            tx.focus_when_shown(shortcuts::EDIT_INPUT, false);
        })
    });
    let delete = m.is_mine.then(|| {
        action_button(
            p,
            "delete",
            t!(tr, "message.delete"),
            t!(tr, "message.delete_label"),
        )
        .on_press(move |s: &mut S| {
            let v = s.view_state_mut();
            v.confirm_delete = Some(id);
            v.messages_version = v.messages_version.wrapping_add(1);
        })
    });
    row()
        .key("actions")
        .role("group")
        .label(t!(tr, "message.actions"))
        .gap(4.0)
        .center_y()
        .child(star)
        .child(react)
        .children(edit)
        .children(delete)
}

fn confirm_delete_row<S: HasViewState>(p: &Palette, tr: Tr, id: zmodel::MessageId) -> El {
    let clear = |s: &mut S| s.view_state_mut().cancel_delete();
    row()
        .key("confirm")
        .role("alertdialog")
        .label(t!(tr, "message.confirm_delete"))
        .w_full()
        .flex_wrap()
        .gap(8.0)
        .px(10.0)
        .py(6.0)
        .center_y()
        .radius(6.0)
        .fill(p.danger.alpha(0.15))
        .border(1.0, p.danger)
        .child(
            text(t!(tr, "message.confirm_delete"))
                .key("text")
                .font(SMALL)
                .color(p.text)
                .max_w_full()
                .wrap()
                .a11y_hidden(),
        )
        .child(
            action_button(
                p,
                "confirm-delete",
                t!(tr, "message.confirm"),
                t!(tr, "message.confirm"),
            )
            .on_press(move |s: &mut S| {
                clear(s);
                s.view_state_mut()
                    .pending_actions
                    .push(UiAction::DeleteMessage(id));
            }),
        )
        .child(
            action_button(
                p,
                "cancel-delete",
                t!(tr, "message.cancel"),
                t!(tr, "message.cancel_delete"),
            )
            .on_press(clear),
        )
}

fn edit_box_text<S: HasViewState>(s: &mut S) -> &mut TextEdit {
    &mut s.view_state_mut().edit_box.text
}

fn edit_area<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let eb = &v.edit_box;
    if eb.loading {
        return text(t!(tr, "message.loading"))
            .key("edit-loading")
            .role("status")
            .font(SMALL)
            .color(p.text_muted);
    }
    let save = |s: &mut S| {
        let v = s.view_state_mut();
        if v.edit_box.saving {
            return;
        }
        v.collect_composer_edits();
        v.pending_actions.push(UiAction::SaveEditMessage);
    };
    let error = eb.error.as_ref().map(|e| {
        text(e.clone())
            .key("edit-error")
            .role("alert")
            .font(SMALL)
            .color(p.danger)
            .w_full()
            .wrap()
    });
    let cancel = action_button(
        p,
        "cancel",
        t!(tr, "message.cancel"),
        t!(tr, "message.cancel_edit"),
    )
    .on_press(push_action::<S>(UiAction::CancelEditMessage));
    // The message's text never arrived. A field here would start empty, and saving it would
    // replace the message.
    if !eb.loaded {
        return col()
            .key("edit")
            .w_full()
            .gap(6.0)
            .children(error)
            .child(row().key("edit-actions").gap(6.0).child(cancel));
    }
    col()
        .key("edit")
        .w_full()
        .gap(6.0)
        .child(
            text_input(&eb.text, BODY)
                .key(shortcuts::EDIT_INPUT)
                .label(t!(tr, "message.edit_label"))
                .dir(Direction::Auto)
                .color(p.text)
                .w_full()
                .wrap_anywhere()
                .min_h(40.0)
                .max_h(240.0)
                .px(10.0)
                .py(8.0)
                .radius(6.0)
                .fill(p.raised)
                .border(1.0, p.accent)
                .read_only(eb.saving)
                .on_edit(edit_box_text::<S>)
                .on_input_change(|s: &mut S, _tx: &mut Tx| {
                    s.view_state_mut().collect_composer_edits();
                })
                .on_submit(move |s: &mut S, _tx: &mut Tx| save(s)),
        )
        .children(error)
        .child(
            row()
                .key("edit-actions")
                .gap(6.0)
                .child(
                    action_button(
                        p,
                        "save",
                        if eb.saving {
                            t!(tr, "message.saving")
                        } else {
                            t!(tr, "message.save")
                        },
                        if eb.saving {
                            t!(tr, "message.saving")
                        } else {
                            t!(tr, "message.save_edit")
                        },
                    )
                    .disabled(eb.saving)
                    .on_press(save),
                )
                .child(cancel),
        )
}

fn message_row<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    m: &MessageRow,
    now_secs: i64,
) -> El {
    let tr = v.tr();
    let header = row()
        .key("meta")
        .w_full()
        .flex_wrap()
        .gap(8.0)
        .center_y()
        .child(
            text(m.sender.clone())
                .key("sender")
                .font(HEADING)
                .color(p.text)
                .dir(Direction::Auto)
                .truncate(),
        )
        .child(
            text(format_message_time(
                tr,
                m.timestamp,
                now_secs,
                v.timestamp_tz,
            ))
            .key("time")
            .dir(Direction::Auto)
            .font(SMALL)
            .color(p.text_faint),
        )
        .children(m.last_edit_timestamp.is_some().then(|| {
            text(t!(tr, "message.edited"))
                .key("edited")
                .font(SMALL)
                .color(p.text_faint)
        }))
        .child(el().key("spacer").grow(1.0))
        // Star, react, edit, and delete name a message of the active Account.
        .children((!m.is_foreign()).then(|| message_actions::<S>(p, tr, m)));
    let reactions = (!m.reactions.is_empty()).then(|| {
        row().key("reactions").flex_wrap().gap(6.0).children(
            m.reactions
                .iter()
                .enumerate()
                .map(|(i, r)| reaction_pill::<S>(p, v, m, i, r)),
        )
    });
    let editing = v.edit_box.message_id.is_some_and(|id| m.is_own(id));
    let body = if editing {
        edit_area::<S>(p, v)
    } else {
        render_doc::<S>(v, p, m)
    };
    let confirm = v
        .confirm_delete
        .filter(|id| m.is_own(*id))
        .map(|id| confirm_delete_row::<S>(p, tr, id));
    let badge = v.is_feed_view().then(|| conversation_badge::<S>(p, tr, m));
    let selected = v
        .selected_message_index
        .and_then(|i| v.conversation.messages.get(i))
        .is_some_and(|s| s.id == m.id && s.origin == m.origin);
    col()
        .key(format!("msg-{}", m.id.0))
        .role("article")
        .label(m.sender.clone())
        .a11y_selected(selected)
        .w_full()
        .gap(4.0)
        .px(20.0)
        .py(6.0)
        .border_sides([0.0, 0.0, 0.0, if selected { 3.0 } else { 0.0 }], p.accent)
        .children(badge)
        .child(header)
        .children(confirm)
        .child(body)
        .children(m.widget.as_ref().map(|w| widget_card::<S>(p, v, m, w)))
        .children(reactions)
}

/// The text a reaction pill shows for its emoji: the Unicode character, or `:name:` for
/// custom and Zulip-specific emoji and for codes that do not decode.
fn reaction_emoji(r: &ReactionPill) -> String {
    let name = format!(":{}:", r.emoji_name);
    if r.reaction_type == "unicode_emoji" {
        decode_unicode_emoji(&r.emoji_code, &name)
    } else {
        name
    }
}

/// What a reaction pill draws for its emoji: the custom emoji's image once it is decoded, else
/// [`reaction_emoji`].
fn reaction_glyph(p: &Palette, v: &PiluzViewState, m: &MessageRow, r: &ReactionPill) -> El {
    let url = r.image_url.as_deref().filter(|_| !m.is_foreign());
    match url.and_then(|url| v.media.get(url)) {
        Some(px) => el()
            .key("emoji-img")
            .size(16.0, 16.0)
            .pixels_fit(px, SurfaceFit::Fit)
            .a11y_hidden(),
        None => text(reaction_emoji(r))
            .key("emoji")
            .font(SMALL)
            .color(p.text)
            .a11y_hidden(),
    }
}

/// A reaction with its count. Pressing it reacts, except on another Account's message.
fn reaction_pill<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    m: &MessageRow,
    i: usize,
    r: &ReactionPill,
) -> El {
    let tr = v.tr();
    let (border, fill) = if r.reacted_by_me {
        (p.accent, p.raised)
    } else {
        (p.hairline, p.sidebar)
    };
    let label = if r.reacted_by_me {
        t!(
            tr,
            "message.reaction_mine",
            emoji = r.emoji_name,
            count = r.count
        )
    } else {
        t!(
            tr,
            "message.reaction",
            emoji = r.emoji_name,
            count = r.count
        )
    };
    let pill = row().key(format!("rx-{i}")).label(label);
    let pill = if m.is_foreign() {
        pill.role("img")
    } else {
        pill.role("button")
            .checked(r.reacted_by_me)
            .hover(p.hairline)
            .on_press(push_action::<S>(UiAction::ToggleReaction {
                message_id: m.id,
                emoji_name: r.emoji_name.clone(),
                emoji_code: r.emoji_code.clone(),
                reaction_type: r.reaction_type.clone(),
            }))
    };
    pill.h(24.0)
        .min_w(24.0)
        .px(8.0)
        .gap(4.0)
        .radius(12.0)
        .center_y()
        .border(1.0, border)
        .fill(fill)
        .child(reaction_glyph(p, v, m, r))
        .child(
            text(r.count.to_string())
                .key("count")
                .font(SMALL)
                .color(if r.reacted_by_me {
                    p.text
                } else {
                    p.text_muted
                })
                .a11y_hidden(),
        )
}

fn load_older_row<S: HasViewState>(p: &Palette, tr: Tr) -> El {
    row()
        .key("load-older")
        .w_full()
        .py(8.0)
        .justify_center()
        .child(
            el().key("button")
                .role("button")
                .label(t!(tr, "message.load_older"))
                .h(28.0)
                .px(12.0)
                .radius(14.0)
                .center()
                .border(1.0, p.hairline)
                .hover(p.raised)
                .on_press(|s: &mut S| {
                    let v = s.view_state_mut();
                    let (Some(conversation), Some(first)) =
                        (v.conversation.key.clone(), v.conversation.messages.first())
                    else {
                        return;
                    };
                    let before_id = first.id;
                    v.pending_actions.push(UiAction::LoadOlderMessages {
                        conversation,
                        before_id,
                    });
                })
                .child(
                    text(t!(tr, "message.load_older"))
                        .key("text")
                        .font(SMALL)
                        .color(p.text_muted)
                        .a11y_hidden(),
                ),
        )
}

/// Row keys of the virtual message list: the "Load older" row, then one per message. Two
/// Organizations can use the same message ID, so another Account's rows carry its ID as well.
fn message_list_key<S: HasViewState>(s: &S, i: usize) -> Cow<'_, str> {
    let messages = &s.view_state().conversation.messages;
    match i.checked_sub(1).and_then(|j| messages.get(j)) {
        Some(m) => Cow::Owned(m.list_key()),
        None if i == 0 => Cow::Borrowed("older"),
        None => Cow::Owned(format!("gone-{i}")),
    }
}

fn message_list_row<S: HasViewState>(s: &S, i: usize, now_secs: i64) -> El {
    let v = s.view_state();
    let p = theme::dark();
    if i == 0 {
        // The list holds on to the first row in view when others are put above it. That must be a
        // message: held on to, this row would leave the reader at the oldest one just loaded.
        return if v.conversation.key.is_none() || !v.conversation.has_older {
            el().key("older").h(0.0).no_scroll_anchor()
        } else {
            load_older_row::<S>(&p, v.tr()).no_scroll_anchor()
        };
    }
    match v.conversation.messages.get(i - 1) {
        Some(m) => message_row::<S>(&p, v, m, now_secs),
        None => el().h(0.0),
    }
}

/// The way back to the newest messages after paging back dropped them from the list.
fn jump_to_latest_row<S: HasViewState>(p: &Palette, tr: Tr) -> El {
    row().w_full().justify_center().child(
        composer::small_button(
            p,
            "jump-to-latest",
            t!(tr, "conversation.jump_to_latest"),
            t!(tr, "conversation.jump_to_latest"),
            true,
        )
        .on_press(push_action::<S>(UiAction::JumpToLatest)),
    )
}

/// What the pane shows in place of a message list without messages.
pub(crate) fn empty_state(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let (title, body) = if v.conversation.key.is_some() {
        (
            t!(tr, "empty.no_messages"),
            t!(tr, "empty.no_messages_body"),
        )
    } else if v.status.has_accounts {
        (t!(tr, "header.no_conversation"), t!(tr, "empty.pick_body"))
    } else {
        (t!(tr, "empty.nothing"), t!(tr, "empty.nothing_body"))
    };
    col()
        .key("empty-state")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .px(16.0)
        .center()
        .gap(8.0)
        .child(text(title).key("title").font(TITLE).color(p.text))
        .child(
            text(body)
                .key("body")
                .w_full()
                .max_w(360.0)
                .wrap()
                .align(Align::Center)
                .font(BODY)
                .color(p.text_muted),
        )
}

/// Hands the visible rows to [`PiluzViewState::record_visible_rows`] and tells the host when
/// that queued unread messages or asked again for an image. Returns false, as this is
/// bookkeeping the view does not draw, so no frame or rebuild follows.
fn note_visible_rows<S: HasViewState>(s: &mut S, rows: VisibleRows) -> bool {
    let noted = s.view_state_mut().record_visible_rows(rows);
    if noted.seen_queued {
        s.on_seen_messages_queued();
    }
    if noted.media_needed {
        s.on_media_needed();
    }
    false
}

pub(crate) fn message_list<S: HasViewState>(v: &PiluzViewState) -> El {
    // One clock reading for the whole list, so its rows agree on what "today" is.
    let now_secs = v.timestamp_now_secs.unwrap_or_else(current_unix_secs);
    let list = col()
        .key("messages")
        .role("log")
        .label(t!(v.tr(), "message.list"))
        .scroll(ScrollSpec { stick_bottom: true })
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .child(
            col()
                .key("message-rows")
                .w_full()
                .pb(8.0)
                .growth(GrowthSpec::default())
                .virtual_rows::<S>(
                    v.conversation.messages.len() + 1,
                    ESTIMATED_ROW,
                    message_list_key::<S>,
                    move |s: &S, i| message_list_row::<S>(s, i, now_secs),
                )
                .virtual_rows_version(v.messages_version)
                .on_visible_rows_detail::<S>(note_visible_rows::<S>),
        );
    // Rune keeps the scroll offset and the height the rows grow from under the list's path. Each
    // view gets its own, or a short Conversation would start where the end of the feed before it
    // was and glide up from there.
    col()
        .key(format!("list-{}", v.list_epoch))
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .child(list)
}

/// The pane's title and controls. In a `compact` pane the search field has a line of its own.
fn conversation_header<S: HasViewState>(p: &Palette, v: &PiluzViewState, compact: bool) -> El {
    let tr = v.tr();
    let conv = &v.conversation;
    let in_view = v.active_view.is_some() && conv.key.is_none();
    let (title, subtitle) = if conv.key.is_some() || in_view {
        let subtitle = match (&v.active_view, conv.messages.len()) {
            (Some(ActiveView::Unread), _) => {
                t!(tr, "header.inbox_count", count = v.unread_rows.len())
            }
            (_, n) => t!(tr, "header.loaded", count = n),
        };
        // A virtual view's title follows the locale at once; a Conversation's comes from the
        // projection.
        let title = match &v.active_view {
            Some(view) if conv.key.is_none() => view_title(tr, view).to_owned(),
            _ => conv.title.clone(),
        };
        (title, subtitle)
    } else {
        (
            t!(tr, "header.no_conversation").to_owned(),
            t!(tr, "header.no_conversation_hint").to_owned(),
        )
    };
    let mark_read = conv.key.clone().filter(|_| conv.unread > 0).map(|key| {
        action_button(
            p,
            "mark-read",
            t!(tr, "sidebar.mark_read"),
            &name_for(t!(tr, "sidebar.mark_read"), &conv.title),
        )
        .on_press(push_action::<S>(UiAction::MarkConversationRead(key)))
    });
    let auto_mark = v.status.has_accounts.then(|| {
        let on = v.auto_mark_read;
        toggle_button(p, "auto-mark-read", t!(tr, "header.auto_mark"), on)
            .help(if on {
                t!(tr, "header.auto_mark_on")
            } else {
                t!(tr, "header.auto_mark_off")
            })
            .on_press(push_action::<S>(UiAction::SetAutoMarkRead(!on)))
    });
    let search = v.status.has_accounts.then(|| search_bar::<S>(p, v));
    let controls = row()
        .gap(8.0)
        .center_y()
        .child(
            col()
                .key("heading")
                .role("heading")
                .label(title.clone())
                .grow(1.0)
                .min_w(if compact { 96.0 } else { 160.0 })
                .gap(2.0)
                .child(
                    text(title)
                        .key("title")
                        .font(HEADING)
                        .color(p.text)
                        .dir(Direction::Auto)
                        .truncate(),
                )
                .child(
                    text(subtitle)
                        .key("subtitle")
                        .font(SMALL)
                        .color(p.text_muted)
                        .truncate(),
                ),
        )
        .children(mark_read)
        .children(auto_mark);
    let header = if compact {
        col()
            .py(8.0)
            .gap(8.0)
            .child(controls.key("controls").w_full())
            .children(search.map(El::w_full))
    } else {
        controls
            .h(HEADER_HEIGHT)
            .children(search.map(|s| s.grow(0.55).min_w(140.0).max_w(260.0)))
    };
    header
        .key("conversation-header")
        .px(20.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], p.hairline)
}

/// What goes between the messages and the composer, from the top: the way back to the newest
/// messages, who is typing, the emoji picker, and what went wrong.
pub(crate) fn pane_overlays<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> Vec<El> {
    let conv = &v.conversation;
    let tr = v.tr();
    let typing = conv.typing_label.as_ref().map(|label| {
        row()
            .key("typing-indicator")
            .role("status")
            .label(label.clone())
            .h(20.0)
            .px(20.0)
            .center_y()
            .child(
                text(label.clone())
                    .key("label")
                    .font(SMALL)
                    .color(p.text_muted)
                    .truncate()
                    .a11y_hidden(),
            )
    });
    // The emoji picker (reactions work in every view) and the write-error banner, outside the
    // composer so the read-only views show them. Each wrapper exists only while its content is
    // open, and only the picker's gives up height to a long Draft.
    let overlay = |key: &'static str| col().key(key).w_full().px(20.0).pb(6.0);
    let picker = composer::emoji_picker::<S>(p, v).map(|picker| {
        overlay("emoji-overlay")
            .shrink()
            .min_h(composer::EMOJI_PICKER_MIN_HEIGHT + 6.0)
            .child(picker)
    });
    let write_error = composer::write_error_banner::<S>(p, v)
        .map(|banner| overlay("write-error-overlay").child(banner));
    let load_error = composer::load_error_banner::<S>(p, v)
        .map(|banner| overlay("load-error-overlay").child(banner));
    let signed_out = composer::signed_out_banner::<S>(p, v)
        .map(|banner| overlay("signed-out-overlay").child(banner));
    let jump = (conv.key.is_some() && conv.detached)
        .then(|| overlay("jump-overlay").child(jump_to_latest_row::<S>(p, tr)));
    [jump, typing, picker, signed_out, load_error, write_error]
        .into_iter()
        .flatten()
        .collect()
}

fn conversation<S: HasViewState>(p: &Palette, v: &PiluzViewState, compact: bool) -> El {
    let conv = &v.conversation;
    let body = match &v.active_view {
        Some(ActiveView::Unread) => unread_view::<S>(p, v),
        _ if v.is_feed_view() && conv.messages.is_empty() => feed_empty(p, v),
        _ if conv.messages.is_empty() => empty_state(p, v),
        _ => message_list::<S>(v),
    };
    let local_badge = v.is_feed_view().then(|| local_search_badge(p, v)).flatten();
    let notes = if local_badge.is_some() {
        local_search_notes(p, v)
    } else {
        Vec::new()
    };
    let scope = search_scope::<S>(p, v);

    let composer = if v.hides_composer() {
        composer_hint(p, v.tr())
    } else {
        composer::composer::<S>(p, v)
    };
    col()
        .key("conversation")
        .role("main")
        .label(conv_label(v))
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(p.content)
        .on_drop_files(composer::drop_files::<S>)
        .child(conversation_header::<S>(p, v, compact))
        .children(scope)
        .children(local_badge)
        .children(notes)
        .child(body)
        .children(pane_overlays::<S>(p, v))
        .child(composer)
}

/// The Conversation pane's accessible name: the open Conversation or view, else the pane's
/// empty-state title.
fn conv_label(v: &PiluzViewState) -> String {
    let tr = v.tr();
    match (&v.active_view, &v.conversation.key) {
        (_, Some(_)) => v.conversation.title.clone(),
        (Some(view), None) => view_title(tr, view).to_owned(),
        (None, None) => t!(tr, "header.no_conversation").to_owned(),
    }
}

/// The status bar's update notice. Clicking it only sets
/// [`PiluzViewState::pending_open_update`] or [`PiluzViewState::pending_install_update`]; `app`
/// checks the release-notes URL and opens it, or installs the release. It is plain text when there
/// is nothing to do: no release notes to open, or a release that was rolled back.
fn update_button<S: HasViewState>(p: &Palette, tr: Tr, update: &UpdateNotice) -> El {
    let version = &update.version;
    let named = t!(tr, "status.update", version = version);
    let with_version = |shown: &str| (shown.to_owned(), format!("{shown}, {named}"));
    let (shown, label) = match update.install {
        UpdateInstall::Manual if update.notes_url.is_none() => (named.clone(), named),
        UpdateInstall::RolledBack => {
            let skipped = t!(tr, "status.update_skipped", version = version);
            (skipped.clone(), skipped)
        }
        UpdateInstall::Manual => {
            let hint = t!(tr, "status.update_hint");
            (named.clone(), format!("{named}, {hint}"))
        }
        UpdateInstall::Available | UpdateInstall::Failed => {
            with_version(t!(tr, "status.update_install"))
        }
        UpdateInstall::Downloading => with_version(t!(tr, "status.update_downloading")),
        UpdateInstall::Ready | UpdateInstall::Restarting => {
            with_version(t!(tr, "status.update_restart"))
        }
    };
    let manual = update.install == UpdateInstall::Manual;
    let inert =
        update.install == UpdateInstall::RolledBack || (manual && update.notes_url.is_none());
    let busy = matches!(
        update.install,
        UpdateInstall::Downloading | UpdateInstall::Restarting
    );
    let quiet = busy || inert;
    let pill = el()
        .key("update-available")
        .role(if inert { "note" } else { "button" })
        .label(label)
        .h(24.0)
        .min_w(24.0)
        .px(10.0)
        .radius(12.0)
        .center()
        .fill(if quiet { p.raised } else { p.accent })
        .disabled(busy)
        .child(
            text(shown)
                .key("text")
                .font(SMALL)
                .color(if quiet { p.text } else { p.accent_text })
                .a11y_hidden(),
        );
    if quiet {
        return pill;
    }
    pill.hover(p.mention_text).on_press(move |s: &mut S| {
        let v = s.view_state_mut();
        if manual {
            v.pending_open_update = true;
        } else {
            v.pending_install_update = true;
        }
    })
}

/// Opens the release notes of an update whose notice does something else.
fn update_notes_button<S: HasViewState>(p: &Palette, tr: Tr, update: &UpdateNotice) -> Option<El> {
    if update.install == UpdateInstall::Manual || update.notes_url.is_none() {
        return None;
    }
    let label = t!(tr, "status.update_notes");
    Some(
        action_button(p, "update-notes", label, label)
            .on_press(|s: &mut S| s.view_state_mut().pending_open_update = true),
    )
}

/// Says that installing the update failed, which the notice in the status bar tries again, or that
/// the release was rolled back.
fn update_error<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> Option<El> {
    let update = v.available_update.as_ref()?;
    let version = &update.version;
    let message = match update.install {
        UpdateInstall::Failed => t!(v.tr(), "status.update_failed").to_owned(),
        UpdateInstall::RolledBack if v.dismissed_rollback.as_ref() != Some(version) => {
            t!(v.tr(), "status.update_rolled_back", version = version)
        }
        _ => return None,
    };
    let dismiss = t!(v.tr(), "composer.dismiss");
    let banner = composer::banner(p, "update-error", "alert", &message, true).child(
        composer::small_button(p, "dismiss", dismiss, dismiss, false).on_press(|s: &mut S| {
            let v = s.view_state_mut();
            let Some(update) = &mut v.available_update else {
                return;
            };
            if update.install == UpdateInstall::RolledBack {
                v.dismissed_rollback = Some(update.version.clone());
            } else {
                update.install = UpdateInstall::Available;
            }
        }),
    );
    Some(
        el().key("update-error-row")
            .w_full()
            .px(12.0)
            .py(4.0)
            .child(banner),
    )
}

fn status_bar<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    use zmodel::ConnectionState;
    let tr = v.tr();
    let status = &v.status;
    let dot = match (status.has_accounts, status.connection) {
        (true, ConnectionState::Connected) => p.online,
        (true, ConnectionState::Connecting | ConnectionState::Backoff { .. }) => p.warning,
        _ => p.offline,
    };
    let right = if status.total_unread > 0 {
        t!(tr, "count.unread", count = status.total_unread)
    } else {
        t!(tr, "status.version", version = env!("CARGO_PKG_VERSION"))
    };
    let label = status.label_tr(tr);
    let update = v.available_update.as_ref();
    let notes = update.and_then(|u| update_notes_button::<S>(p, tr, u));
    // A narrow window has no room for both buttons and the count.
    let right = (notes.is_none() || !v.narrow_window)
        .then(|| text(right).key("right").font(SMALL).color(p.text_faint));
    let update = update.map(|u| update_button::<S>(p, tr, u));
    row()
        .key("status-bar")
        .role("status")
        .label(label.clone())
        .w_full()
        .h(STATUS_HEIGHT)
        .px(12.0)
        .gap(10.0)
        .center_y()
        .justify_between()
        .fill(p.rail)
        .border_sides([1.0, 0.0, 0.0, 0.0], p.hairline)
        .child(
            row()
                .key("connection")
                .shrink()
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(el().key("dot").size(8.0, 8.0).radius(4.0).fill(dot))
                .child(
                    text(label)
                        .key("label")
                        .font(SMALL)
                        .color(p.text_muted)
                        .truncate()
                        .a11y_hidden(),
                ),
        )
        .child(
            row()
                .key("status-right")
                .gap(10.0)
                .center_y()
                .children(notes)
                .children(update)
                .children(right),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    const UTC_MINUS_3: TimeZone = TimeZone::FixedOffset(-3 * 3600);
    /// 2026-12-24 22:12:23 UTC, 19:12 at UTC-3.
    const SENT: i64 = 1_798_150_343;

    /// CLDR separates the time from AM/PM with a narrow no-break space.
    fn shown(locale: &str, sent: i64, now: i64, tz: TimeZone) -> String {
        format_message_time(Tr::new(locale), sent, now, tz).replace(['\u{202f}', '\u{a0}'], " ")
    }

    #[test]
    fn a_message_from_today_shows_the_local_time_alone() {
        assert_eq!(shown("es", SENT, SENT + 60, UTC_MINUS_3), "19:12");
        assert_eq!(shown("en", SENT, SENT + 60, UTC_MINUS_3), "7:12 PM");
        assert_eq!(shown("es", SENT, SENT + 60, TimeZone::Utc), "22:12");
    }

    #[test]
    fn a_message_from_another_day_or_year_shows_its_date() {
        // 2026-12-20 09:15 UTC, read on 2026-12-24.
        assert_eq!(
            shown("en", 1_797_758_100, SENT, UTC_MINUS_3),
            "Sun, Dec 20, 6:15 AM"
        );
        // One year before SENT.
        assert_eq!(
            shown("en", SENT - 365 * 86_400, SENT, UTC_MINUS_3),
            "Dec 24, 2025, 7:12 PM"
        );
        // The same day and month of another year is not today.
        assert!(shown("es", SENT - 365 * 86_400, SENT, UTC_MINUS_3).contains("2025"));
    }

    #[test]
    fn days_change_at_local_midnight() {
        // Sent 2026-12-24 22:00 at UTC-3, which is 2026-12-25 01:00 UTC.
        let sent = 1_798_160_400;
        assert_eq!(shown("en", sent, sent + 3_600, UTC_MINUS_3), "10:00 PM");
        assert_eq!(shown("en", sent, sent + 3_600, TimeZone::Utc), "1:00 AM");
        // Three hours later it is the 25th at UTC-3 too, so the message is from yesterday there
        // and still from today in UTC.
        let later = sent + 3 * 3_600;
        assert_eq!(
            shown("en", sent, later, UTC_MINUS_3),
            "Thu, Dec 24, 10:00 PM"
        );
        assert_eq!(shown("en", sent, later, TimeZone::Utc), "1:00 AM");
        // SENT is 2026-12-24 in both zones. At 01:00 UTC on the 25th only UTC has a new day.
        assert_eq!(shown("en", SENT, sent, UTC_MINUS_3), "7:12 PM");
        assert_eq!(
            shown("en", SENT, sent, TimeZone::Utc),
            "Thu, Dec 24, 10:12 PM"
        );
    }

    #[test]
    fn local_times_match_the_system_zone_in_winter_and_summer() {
        // 2024-01-15 12:34 UTC and 2024-07-15 12:34 UTC. German shows two-digit 24-hour times.
        for sent in [1_705_322_040, 1_721_046_840] {
            let local = LocalTime::at(sent * 1000);
            assert_eq!(
                shown("de", sent, sent, TimeZone::Local),
                format!("{:02}:{:02}", local.hour, local.minute)
            );
        }
    }

    #[test]
    fn extreme_timestamps_do_not_overflow() {
        for tz in [TimeZone::Local, TimeZone::Utc, UTC_MINUS_3] {
            for sent in [i64::MIN, -1, 0, i64::MAX] {
                for now in [i64::MIN, 0, i64::MAX] {
                    assert!(!shown("en", sent, now, tz).is_empty());
                }
            }
        }
    }

    #[test]
    fn parses_only_rrggbb_colors() {
        assert!(parse_hex_color("#76ce90").is_some());
        for bad in ["76ce90", "#fff", "#76ce9g", "#76ce900", ""] {
            assert!(parse_hex_color(bad).is_none(), "{bad:?}");
        }
    }
}
