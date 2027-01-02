//! The window layout: sidebar, Conversation pane, and the status bar while something is wrong.

use std::borrow::Cow;
use std::time::{SystemTime, UNIX_EPOCH};

use rune::{
    Align, Color, Cx, Cycle, Direction, El, GrowthSpec, Icon, LocalTime, ScrollSpec, SurfaceFit,
    TextEdit, Tx, VisibleRows, col, el, icon, row, text, text_input,
};
use rune_i18n::{DateSkeleton, TimeZone};
use zmodel::{ActiveView, ConversationKey, UiAction};

use crate::channel_browser::channel_browser;
use crate::channel_list::{channel_customize, channel_menu, channels_section};
use crate::channel_view::{back_to_channel, channel_view, cut_start};
use crate::composer::{self, ComposerMode, action_button, focus_body};
use crate::dm_inbox::{dm_inbox, dm_menu, header_button, person_name, presence_dot, with_presence};
use crate::dm_picker;
use crate::forward::forward_dialog;
use crate::i18n::{Tr, t};
use crate::icons::{COPY, DOTS, NOT_SENT, PANEL, PENCIL, QUOTE, REACT, STAR, STAR_FILLED, TRASH};
use crate::intent::{HostIntent, UpdateIntent};
use crate::login::login_view;
use crate::message_menu;
use crate::org_switcher::{TRIGGER, org_switcher, switcher_trigger};
use crate::pane_resize::sidebar_divider;
use crate::render_doc::{decode_unicode_emoji, render_doc};
use crate::settings::{
    HEADER_BUTTON, edit_keys, font_family_menu, frequency_menu, icon_button, mute_button,
    notifications_button, settings_button, settings_dialog,
};
use crate::shortcuts;
use crate::state::{
    HasViewState, MESSAGE_LIST, MessageRow, OrgRailItem, OutboxRow, OutboxStatus, PersonRow,
    PiluzViewState, ReactionPill, SIDEBAR_FOLD_AT_END, SIDEBAR_PEOPLE_PREVIEW, UpdateInstall,
    UpdateNotice, UpdateProgress, UpdateStep, display_topic, view_title,
};
use crate::theme::{
    self, BODY, COMPACT_HEADER, HEADER_HEIGHT, HEADING, NARROW_WINDOW, Palette, SIDEBAR_WIDTH,
    SMALL, STATUS_HEIGHT, sidebar_section_style,
};
use crate::virtual_views::{
    conversation_badge, drafts_view, feed_empty, local_search_badge, local_search_notes,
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
    cx.zoom(v.zoom_factor());
    let p = theme::resolve(
        &v.shared.prefs,
        cx.system_dark(),
        v.shared.custom_background.is_some(),
    );
    let width = cx.window_width();
    let narrow = width < NARROW_WINDOW;
    let sidebar_shown = v.sidebar_open.unwrap_or(!narrow);
    // Without hover, what hover would reveal is always drawn.
    let touch = cx.hover_none();
    let panes = row().key("panes").w_full().grow(1.0).min_h(0.0);
    let panes = if v.login.open {
        panes
            // Out of sight, reach, and the accessibility tree, but still mounted: Rune forgets how
            // far a list was scrolled once it is gone, and Cancel goes back to this one.
            .children(sidebar_shown.then(|| sidebar::<S>(&p, v, touch).hidden(true)))
            .child(login_view::<S>(&p, v))
    } else if narrow && sidebar_shown {
        panes.child(sidebar::<S>(&p, v, touch).w(SIDEBAR_WIDTH).grow(1.0))
    } else {
        let main_width = v.main_width_in(width, sidebar_shown);
        panes
            .children(sidebar_shown.then(|| {
                sidebar::<S>(&p, v, touch)
                    .w(v.sidebar_width_in(width) - 1.0)
                    .shrink_by(0.0)
            }))
            // Not a border of the sidebar, whose rows would paint over it.
            .children(sidebar_shown.then(|| sidebar_divider::<S>(&p, v, width)))
            .child(match &v.active_view {
                Some(ActiveView::Inbox { .. }) => {
                    dm_inbox::<S>(&p, v, main_width, sidebar_shown, touch)
                }
                _ => conversation::<S>(&p, v, main_width, sidebar_shown, touch),
            })
    };
    let menu = (sidebar_shown && !v.login.open)
        .then(|| channel_menu::<S>(&p, v))
        .flatten();
    let customize_menu = (sidebar_shown && !v.login.open)
        .then(|| channel_customize::<S>(&p, v))
        .flatten();
    let dm_menu = (!v.login.open).then(|| dm_menu::<S>(&p, v)).flatten();
    let schedule_menu = (!v.login.open)
        .then(|| crate::composer::schedule_menu::<S>(&p, v))
        .flatten();
    let switcher = org_switcher::<S>(&p, v, sidebar_shown);
    let image = crate::image_viewer::image_viewer::<S>(&p, v, cx.window_size());
    let help = v
        .is_shortcuts_help_open()
        .then(|| shortcuts_help::<S>(&p, v));
    let message_menu = message_menu::message_menu::<S>(&p, v);
    let picker = dm_picker::dm_picker::<S>(&p, v);
    let forward = forward_dialog::<S>(&p, v);
    let browser = channel_browser::<S>(&p, v);
    let settings = settings_dialog::<S>(&p, v, cx.window_size());
    let settings_menu = frequency_menu::<S>(&p, v);
    let fonts_menu = font_family_menu::<S>(&p, v);
    let mcp_hover = crate::mcp_status::mcp_hover_overlay(&p, v);
    let own_status = crate::own_status::own_status_panel::<S>(&p, v, sidebar_shown);
    let mcp_panel = crate::mcp_status::mcp_panel::<S>(&p, v);
    let window = col()
        .key("window")
        .role("window")
        .label(t!(v.tr(), "app.name"))
        .lang(v.effective_locale())
        .w_full()
        .h_full()
        .fill(p.window);
    let window = crate::background::apply_window_background(
        window,
        v.shared.prefs.background,
        v.shared.prefs.theme_preset,
        &p,
        v.shared.custom_background.as_ref(),
    );
    let prism_rim = p.has_prism_rim.then(|| {
        let rim = crate::background::prism_rim(v.shared.prefs.theme_preset, &p);
        el().key("theme-prism-rim")
            .w_full()
            .h(2.0)
            .shrink_by(0.0)
            .pixels_fit(&rim, SurfaceFit::Fill)
            .a11y_hidden()
    });
    window
        // Rune fades every element in and out by default, so a switch would draw the old view
        // through the new one. Everything the window gains or loses lands at once instead.
        .instant_changes()
        // The view reads the width itself, so noting it here redraws nothing.
        .on_layout_tx(|s: &mut S, [_, _, width, _], tx| {
            let v = s.view_state_mut();
            v.narrow_window = width < NARROW_WINDOW;
            v.window_width = width;
            v.drop_hidden_channel_menu();
            tx.live_only();
        })
        .on_key_preview(shortcuts::preview_key::<S>)
        .key_layer(shortcuts::layer_key::<S>)
        .children(prism_rim)
        .child(panes)
        .children(update_error::<S>(&p, v))
        .children(status_bar::<S>(&p, v))
        .children(menu)
        .children(customize_menu)
        .children(dm_menu)
        .children(schedule_menu)
        .children(message_menu)
        .children(switcher)
        .children(picker)
        .children(forward)
        .children(browser)
        .children(settings)
        .children(settings_menu)
        .children(fonts_menu)
        .children(help)
        .children(image)
        .children(mcp_hover)
        .children(mcp_panel)
        .children(own_status)
}

pub(crate) fn push_action<S: HasViewState>(action: UiAction) -> impl Fn(&mut S) + 'static {
    move |s: &mut S| s.view_state_mut().push_action(action.clone())
}

/// Opens `key` from the sidebar. A new Topic in progress goes back to a reply, even when `key`
/// is already the open Conversation.
pub(crate) fn open_conversation<S: HasViewState>(
    key: ConversationKey,
) -> impl Fn(&mut S) + 'static {
    move |s: &mut S| go_to_conversation(s.view_state_mut(), key.clone())
}

/// Opens the Direct Message `key` and moves focus to the composer, so the next keys are its text and
/// not shortcuts.
pub(crate) fn open_dm<S: HasViewState>(key: ConversationKey) -> impl Fn(&mut S, &mut Tx) + 'static {
    move |s: &mut S, tx: &mut Tx| {
        go_to_conversation(s.view_state_mut(), key.clone());
        tx.focus_when_shown_in("composer", "body", false);
    }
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
    v.push_action(open);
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

pub(crate) fn with_unsent(tr: Tr, name: String, has_unsent: bool) -> String {
    if has_unsent {
        format!("{name}, {}", t!(tr, "sidebar.not_sent"))
    } else {
        name
    }
}

pub(crate) fn unsent_mark(p: &Palette, has_unsent: bool) -> Option<El> {
    has_unsent.then(|| {
        icon(&NOT_SENT, 14.0)
            .key("unsent")
            .color(p.warning)
            .shrink_by(0.0)
            .a11y_hidden()
    })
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
    let now = civil_time(now_secs.saturating_mul(1000), tz);
    format_message_time_at(tr, timestamp_secs, now, tz)
}

pub(crate) fn format_message_time_at(
    tr: Tr,
    timestamp_secs: i64,
    now: LocalTime,
    tz: TimeZone,
) -> String {
    let sent_ms = timestamp_secs.saturating_mul(1000);
    let sent = civil_time(sent_ms, tz);
    let skeleton = if sent.year != now.year {
        DateSkeleton::YMMMdJm
    } else if (sent.month, sent.day) != (now.month, now.day) {
        DateSkeleton::MMMEdJm
    } else {
        DateSkeleton::Jm
    };
    tr.date_time(sent_ms, skeleton, tz)
}

fn full_message_time(tr: Tr, timestamp_secs: i64, tz: TimeZone) -> String {
    let sent_ms = timestamp_secs.saturating_mul(1000);
    format!(
        "{}, {}",
        tr.date_time(sent_ms, DateSkeleton::YMMMMEEEEd, tz),
        tr.date_time(sent_ms, DateSkeleton::Jm, tz)
    )
}

/// Shows or hides the sidebar, which `shown` says it is now.
pub(crate) fn sidebar_toggle<S: HasViewState>(p: &Palette, tr: Tr, shown: bool) -> El {
    let label = t!(tr, "sidebar.label");
    let ink = p.text_muted;
    icon_button(
        p,
        "toggle-sidebar",
        label,
        label,
        &PANEL,
        ink,
        HEADER_BUTTON,
    )
    .expanded(shown)
    .radius(6.0)
    .on_press(move |s: &mut S, tx: &mut Tx| {
        let v = s.view_state_mut();
        let show = !shown;
        // Going back to what this width shows anyway is no choice to keep, or it would
        // stick at the other width.
        v.sidebar_open = (show == v.narrow_window).then_some(show);
        // The user's choice, which closing the remove question keeps.
        v.sidebar_before_remove = None;
        v.confirm_remove = None;
        // The button moves to the header of what is shown now.
        tx.focus_when_shown("toggle-sidebar", tx.focus_visible());
    })
}

/// A badge count, capped at `99+`.
pub(crate) fn badge_count(n: usize) -> String {
    if n > 99 {
        "99+".to_owned()
    } else {
        n.to_string()
    }
}

pub(crate) fn section_label(
    p: &Palette,
    v: &PiluzViewState,
    key: &'static str,
    label: &'static str,
) -> El {
    text(label)
        .key(key)
        .role("heading")
        .font(sidebar_section_style(v.sidebar_section_font_size()))
        .color(p.text_muted)
        .w_full()
        .mt(8.0)
        .pl(16.0)
        .pr(12.0)
        .pt(12.0)
        .pb(6.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], p.hairline)
        .truncate()
        .help_when_truncated(label)
}

/// Grey bars standing in for rows that load once an Organization is connected.
pub(crate) fn skeleton_rows(p: &Palette, prefix: &'static str, widths: &[f32]) -> Vec<El> {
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

/// Says that a sidebar list has no rows. The tooltip has all of it when the sidebar is too narrow.
pub(crate) fn empty_label(p: &Palette, key: &'static str, label: &'static str) -> El {
    text(label)
        .key(key)
        .font(SMALL)
        .color(p.text_faint)
        .px(16.0)
        .py(6.0)
        .truncate()
        .help(label)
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
            .fill(p.badge_bg)
            .child(
                text(count.to_string())
                    .key("count")
                    .font(SMALL)
                    .color(p.badge_text),
            )
    })
}

/// A person in the People section. Pressing the row opens the Direct Message with them.
fn person_row<S: HasViewState>(p: &Palette, v: &PiluzViewState, person: &PersonRow) -> El {
    let tr = v.tr();
    let presence = (!v.sidebar.presence_disabled).then_some(person.presence);
    let name = with_presence(tr, &person.label(), presence);
    p.apply_active_row(
        row()
            .key(format!("person-{}", person.id.0))
            .role("button")
            .label(with_unsent(
                tr,
                with_unread(tr, &name, person.unread),
                person.has_unsent,
            ))
            .checked(person.active)
            .h(28.0)
            .px(16.0)
            .gap(8.0)
            .center_y(),
        person.active,
    )
    .on_press(open_dm::<S>(person.dm_key.clone()))
    .children(presence.map(|status| presence_dot(p, status)))
    .child(person_name(p, &person.full_name, person.disambiguator.as_deref(), BODY).grow(1.0))
    .children(unsent_mark(p, person.has_unsent))
    .children(unread_badge(p, person.unread))
}

/// The People section's rows: the first [`SIDEBAR_PEOPLE_PREVIEW`] and the person whose Direct
/// Message is open, or everyone in [`crate::SidebarView::people`] once the user asks for more, and
/// then the rows that switch between the two when they differ.
fn people_rows<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> Vec<El> {
    let tr = v.tr();
    let people = &v.sidebar.people;
    let expanded = v.lists_all_people();
    let stays = |(i, person): &(usize, &PersonRow)| {
        *i < SIDEBAR_PEOPLE_PREVIEW || person.active || person.has_unsent
    };
    let folded = people.iter().enumerate().filter(stays).count();
    let mut rows: Vec<El> = people
        .iter()
        .enumerate()
        .filter(|row| expanded || stays(row))
        .map(|(_, person)| person_row::<S>(p, v, person))
        .collect();
    if folded < people.len() {
        let fold = fold_people_row::<S>(p, tr, expanded);
        if !expanded {
            rows.push(fold);
            return rows;
        }
        // "Show fewer" takes the place "Show more" was pressed in, so it needs no scrolling to.
        let at = folded.min(rows.len());
        let below = rows.len() - at;
        rows.insert(at, fold);
        // Far below it, a second one saves scrolling back up.
        if below > SIDEBAR_FOLD_AT_END {
            rows.push(fewer_people_at_end_row::<S>(p, tr));
        }
    }
    // The Inbox's search finds everyone.
    if v.sidebar.total_people > people.len() {
        rows.push(
            sidebar_action_row(p, "more-people", t!(tr, "sidebar.more_people")).on_press(
                |s: &mut S| {
                    shortcuts::open_view(s.view_state_mut(), ActiveView::Inbox { selected: None });
                },
            ),
        );
    }
    rows
}

/// Lists the first people only, when `expanded`, or all of them. The button that takes this one's
/// place gets its focus.
fn fold_people_row<S: HasViewState>(p: &Palette, tr: Tr, expanded: bool) -> El {
    const MORE: &str = "show-more-people";
    const FEWER: &str = "show-fewer-people";
    let (key, other, label) = if expanded {
        (FEWER, MORE, t!(tr, "sidebar.show_fewer_people"))
    } else {
        (MORE, FEWER, t!(tr, "sidebar.show_more_people"))
    };
    sidebar_action_row(p, key, label).on_press(move |s: &mut S, tx: &mut Tx| {
        s.view_state_mut().list_all_people(!expanded);
        tx.focus(other, tx.focus_visible());
    })
}

/// "Show fewer" under a long list of people. Folding takes the rows above it away, so "Show
/// more" is scrolled to and takes focus.
fn fewer_people_at_end_row<S: HasViewState>(p: &Palette, tr: Tr) -> El {
    let label = t!(tr, "sidebar.show_fewer_people");
    sidebar_action_row(p, "show-fewer-people-end", label)
        // Told apart from the one further up, its sibling.
        .label(name_for(label, t!(tr, "sidebar.end_of_list")))
        .on_press(|s: &mut S, tx: &mut Tx| {
            s.view_state_mut().list_all_people(false);
            tx.scroll_into_view_in("sidebar-lists", "show-more-people");
            tx.focus("show-more-people", tx.focus_visible());
        })
}

/// A row under the people or sidebar lists that runs an action.
pub(crate) fn sidebar_action_row(p: &Palette, key: &'static str, label: &'static str) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .w_full()
        .h(28.0)
        .px(16.0)
        .center_y()
        .hover(p.raised)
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

/// Shared base for single-line text inputs.
pub(crate) fn single_line_input(
    p: &Palette,
    edit: &TextEdit,
    font: rune::TextStyle,
    key: &'static str,
    label: &'static str,
    placeholder: &'static str,
) -> El {
    text_input(edit, font)
        .key(key)
        .single_line()
        .label(label)
        .placeholder(placeholder, p.text_faint)
        .dir(Direction::Auto)
        .color(p.text)
        .align_y(Align::Center)
        .border(1.0, Color::TRANSPARENT)
        .focus_border(p.accent)
}

/// Single-line search field used inside modals and the emoji picker.
pub(crate) fn modal_search_input(
    p: &Palette,
    edit: &TextEdit,
    key: &'static str,
    label: &'static str,
) -> El {
    single_line_input(p, edit, BODY, key, label, label)
        .w_full()
        .h(30.0)
        .shrink_by(0.0)
        .px(8.0)
        .radius(6.0)
        .fill(p.window)
}

/// The title of a dialog and the button that closes it.
pub(crate) fn dialog_header(p: &Palette, title: &'static str, close: El, heading_role: bool) -> El {
    let heading = text(title)
        .key("title")
        .font(HEADING)
        .color(p.text)
        .min_w(0.0)
        .truncate();
    let heading = if heading_role {
        heading.role("heading")
    } else {
        heading
    };
    row()
        .key("header")
        .w_full()
        .shrink_by(0.0)
        .gap(8.0)
        .center_y()
        .justify_between()
        .child(heading)
        .child(close)
}

/// The card of a modal dialog. Callers place it inside a backdrop and set its width and height
/// rules.
#[allow(clippy::too_many_arguments)]
pub(crate) fn modal_card<S: HasViewState>(
    p: &Palette,
    key: &'static str,
    title: &'static str,
    gap: f32,
    close: impl Fn(&mut S) + 'static,
    key_layer: impl Fn(&mut S, &rune::KeyEvent, &mut Tx) -> bool + 'static,
) -> El {
    col()
        .key(key)
        .role("dialog")
        .label(title)
        .modal(true, close)
        // The window's handlers do not run behind a modal.
        .key_layer(key_layer)
        .padding(20.0)
        .gap(gap)
        .radius(10.0)
        .fill(p.sidebar)
        .border(1.0, p.hairline)
}

/// Shared backdrop covering the window behind a centered modal.
pub(crate) fn modal_backdrop(p: &Palette, key: &'static str) -> El {
    el().key(key)
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .px(16.0)
        .center()
        .fill(p.backdrop)
}

/// Shared inline danger confirmation `alertdialog` box.
pub(crate) fn danger_confirm_dialog(
    p: &Palette,
    key: &'static str,
    question: String,
    body: &'static str,
    confirm: El,
    cancel: El,
) -> El {
    col()
        .key(key)
        .role("alertdialog")
        .label(question.clone())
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
                .dir(Direction::Auto)
                .w_full()
                .wrap_anywhere()
                .a11y_hidden(),
        )
        .child(
            text(body)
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
                .child(confirm)
                .child(cancel),
        )
}

/// Key of the question about removing the Organization on screen.
const CONFIRM_REMOVE: &str = "confirm-remove";

/// Takes back the question about removing an Organization. Focus inside it goes back to the
/// switcher's button.
pub(crate) fn cancel_remove(v: &mut PiluzViewState, tx: &mut Tx) {
    let focused = tx.focus_within(CONFIRM_REMOVE);
    v.close_remove_question();
    if !focused {
        return;
    }
    if v.sidebar_open.unwrap_or(!v.narrow_window) {
        tx.return_focus(TRIGGER, tx.focus_visible());
    } else {
        // The switcher's button went away with the sidebar.
        tx.focus_when_shown("toggle-sidebar", tx.focus_visible());
    }
}

/// Asks whether to remove `org`, under the sidebar's header.
fn confirm_remove_panel<S: HasViewState>(p: &Palette, tr: Tr, org: &OrgRailItem) -> El {
    let id = org.account_id.clone();
    let question = t!(tr, "account.confirm_remove", name = org.name);
    let remove = t!(tr, "account.remove");
    let cancel = t!(tr, "message.cancel");
    danger_confirm_dialog(
        p,
        CONFIRM_REMOVE,
        question,
        t!(tr, "account.confirm_remove_body"),
        action_button(
            p,
            "confirm-remove-org",
            remove,
            &name_for(remove, &org.name),
        )
        .on_press(move |s: &mut S| {
            let v = s.view_state_mut();
            v.close_remove_question();
            // Typed text names no Account, so it has to be queued before another
            // one becomes active.
            v.collect_composer_edits();
            v.push_action(UiAction::RemoveAccount(id.clone()));
        }),
        action_button(
            p,
            "cancel-remove",
            cancel,
            &name_for(cancel, t!(tr, "account.remove_hint")),
        )
        .on_press(|s: &mut S, tx: &mut Tx| cancel_remove(s.view_state_mut(), tx)),
    )
    .mx(8.0)
    .my(8.0)
}

fn sidebar<S: HasViewState>(p: &Palette, v: &PiluzViewState, touch: bool) -> El {
    let tr = v.tr();
    let s = &v.sidebar;
    let org = v.organizations.iter().find(|o| o.active);
    let asking = org.filter(|o| v.confirm_remove.as_ref() == Some(&o.account_id));
    let mut header = row()
        .key("sidebar-header")
        .h(HEADER_HEIGHT)
        .shrink_by(0.0)
        .px(6.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], p.hairline)
        .child(
            row()
                .key("switcher")
                .grow(1.0)
                .min_w(0.0)
                .child(switcher_trigger::<S>(p, v).shrink().min_w(0.0)),
        );
    // The login view has its own Settings button and no sidebar to hide.
    if !v.login.open {
        header = header
            .child(notifications_button::<S>(p, v))
            .child(settings_button::<S>(p, v))
            .child(sidebar_toggle::<S>(p, tr, true));
    }

    // Skeleton bars only stand in before any Organization exists; a connected Organization
    // with nothing to list says so.
    let loading = !v.status.has_accounts;
    let people: Vec<El> = if s.people.is_empty() {
        if loading {
            skeleton_rows(p, "people-skeleton", &[100.0, 132.0, 84.0])
        } else {
            vec![empty_label(p, "people-empty", t!(tr, "sidebar.no_people"))]
        }
    } else {
        people_rows::<S>(p, v)
    };

    let sidebar = col()
        .key("sidebar")
        .role("navigation")
        .label(t!(tr, "sidebar.label"))
        .h_full()
        .fill(p.pane_sidebar)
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
                .pt(8.0)
                .pb(12.0)
                .children(views_section::<S>(p, v))
                .children(channels_section::<S>(p, v, touch))
                .child(section_label(
                    p,
                    v,
                    "people-label",
                    t!(tr, "sidebar.people"),
                ))
                .children(
                    v.status
                        .has_accounts
                        .then(|| dm_picker::new_dm_button::<S>(p, tr)),
                )
                .children(people),
        );
    p.apply_pane_blur(sidebar.children(crate::own_status::own_status_button::<S>(p, v)))
}

/// A button of a message, drawn as a picture.
fn message_button(
    p: &Palette,
    key: impl Into<String>,
    label: &str,
    picture: &'static Icon,
    ink: Color,
) -> El {
    icon_button(p, key, label, label, picture, ink, (24.0, 24.0))
        .radius(6.0)
        .hover(p.hairline)
}

/// The buttons of a message. Another Account's can only be copied: the others name a message of
/// the active one.
fn message_actions<S: HasViewState>(p: &Palette, v: &PiluzViewState, m: &MessageRow) -> El {
    let tr = v.tr();
    let actions = row()
        .key("actions")
        .role("group")
        .label(t!(tr, "message.actions"))
        .shrink_by(0.0)
        .gap(2.0)
        .center_y();
    let origin = m.origin.as_ref().map(|o| o.account.clone());
    let id = m.id;
    let ink = p.text_muted;
    let copy = message_button(p, "copy", t!(tr, "message.copy_label"), &COPY, ink).on_press(
        move |s: &mut S, tx: &mut Tx| {
            let messages = &s.view_state().conversation.messages;
            let is_this = |m: &&MessageRow| {
                m.id == id && m.origin.as_ref().map(|o| &o.account) == origin.as_ref()
            };
            if let Some(m) = messages.iter().find(is_this) {
                tx.copy(m.body.plain_text());
            }
        },
    );
    if m.is_foreign() {
        return actions.child(copy);
    }
    let quote = v.can_quote().then(|| {
        message_button(p, "quote", t!(tr, "message.quote_label"), &QUOTE, ink).on_press(
            move |s: &mut S, tx: &mut Tx| {
                if s.view_state_mut().quote_message(id) {
                    focus_body(tx);
                }
            },
        )
    });
    let star = if m.starred {
        message_button(p, "star", t!(tr, "message.unstar"), &STAR_FILLED, p.warning)
    } else {
        message_button(p, "star", t!(tr, "message.star"), &STAR, ink)
    }
    .checked(m.starred)
    .on_press(push_action::<S>(UiAction::ToggleStar(id)));
    let react = message_button(p, "react", t!(tr, "message.react"), &REACT, ink).on_press(
        move |s: &mut S, tx: &mut Tx| {
            message_menu::react_to(s.view_state_mut(), id, tx);
        },
    );
    // `AccountState` has no realm message-editing policy yet, so Edit shows on every own
    // message and the server rejects edits it does not allow.
    let edit = m.is_mine.then(|| {
        message_button(p, "edit", t!(tr, "message.edit_label"), &PENCIL, ink).on_press(
            move |s: &mut S, tx: &mut Tx| {
                shortcuts::begin_edit(s.view_state_mut(), id, tx);
            },
        )
    });
    let delete = m.is_mine.then(|| {
        message_button(p, "delete", t!(tr, "message.delete_label"), &TRASH, ink).on_press(
            move |s: &mut S| {
                let v = s.view_state_mut();
                v.confirm_delete = Some(id);
                v.messages_version = v.messages_version.wrapping_add(1);
            },
        )
    });
    let open = v.message_menu().is_some_and(|menu| menu.message == id);
    let key = message_menu::menu_button_key(id);
    let more = message_button(p, key, t!(tr, "message.more_actions"), &DOTS, ink)
        .expanded(open)
        .on_press(message_menu::open_menu::<S>(id));
    actions
        .child(star)
        .child(react)
        .children(quote)
        .child(copy)
        .children(edit)
        .children(delete)
        .child(more)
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
                s.view_state_mut().push_action(UiAction::DeleteMessage(id));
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

/// `surface` differs from the fill of the row, so Save and Cancel show on it.
fn edit_area<S: HasViewState>(p: &Palette, v: &PiluzViewState, surface: Color) -> El {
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
        v.push_action(UiAction::SaveEditMessage);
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
    .fill(surface)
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
                .help(edit_keys(v))
                .return_inserts_newline(v.shared.prefs.edit_enter_adds_line)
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
                    .fill(surface)
                    .disabled(eb.saving)
                    .on_press(save),
                )
                .child(cancel),
        )
}

fn sender_name<S: HasViewState>(p: &Palette, v: &PiluzViewState, m: &MessageRow) -> El {
    let name = |key: &'static str| {
        text(m.sender.clone())
            .key(key)
            .font(HEADING)
            .color(p.text)
            .dir(Direction::Auto)
            .shrink()
            .min_w(0.0)
            .truncate()
    };
    let me = v.current_user.filter(|_| !m.is_mine && !m.is_foreign());
    let Some(me) = me else {
        return name("sender");
    };
    let conversation = ConversationKey::direct_message([m.sender_id, me]);
    row()
        .key("sender")
        .role("button")
        .label(m.sender.clone())
        .help(t!(v.tr(), "composer.message_to", title = m.sender))
        .h(24.0)
        .min_w(24.0)
        .shrink()
        .center_y()
        .radius(4.0)
        .hover(p.hairline)
        .focus_ring(2.0, 0.0, p.accent)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            go_to_conversation(s.view_state_mut(), conversation.clone());
            tx.focus_when_shown_in("composer", "body", false);
        })
        .child(name("name").a11y_hidden())
}

fn new_messages_divider(p: &Palette, tr: Tr) -> El {
    let line = |key: &'static str| el().key(key).h(1.0).grow(1.0).fill(p.accent);
    let label = t!(tr, "message.new_messages");
    row()
        .key("new-messages")
        .role("separator")
        .label(label)
        .w_full()
        .gap(8.0)
        .center_y()
        .child(line("before"))
        .child(
            text(label)
                .key("text")
                .font(SMALL)
                .color(p.text)
                .shrink_by(0.0)
                .a11y_hidden(),
        )
        .child(line("after"))
}

pub(crate) fn message_row<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    m: &MessageRow,
    now: LocalTime,
    touch: bool,
) -> El {
    let tr = v.tr();
    let selected = v
        .selected_message_index
        .and_then(|i| v.conversation.messages.get(i))
        .is_some_and(|s| s.id == m.id && s.origin == m.origin);
    let menu_open = v.message_menu().is_some_and(|menu| m.is_own(menu.message));
    // What sits on the row differs from it, selected or not.
    let surface = if selected { p.window } else { p.raised };
    let header = row()
        .key("meta")
        .w_full()
        .gap(8.0)
        .center_y()
        .child(sender_name::<S>(p, v, m))
        .child(
            text(format_message_time_at(tr, m.timestamp, now, v.timestamp_tz))
                .key("time")
                .help(full_message_time(tr, m.timestamp, v.timestamp_tz))
                .font(SMALL)
                .color(p.text_faint)
                .shrink_by(0.0),
        )
        .children(m.last_edit_timestamp.is_some().then(|| {
            text(t!(tr, "message.edited"))
                .key("edited")
                .font(SMALL)
                .color(p.text_faint)
                .shrink_by(0.0)
        }))
        .child(el().key("spacer").grow(1.0))
        .child(
            message_actions::<S>(p, v, m)
                .group_opacity(
                    if selected || touch || menu_open {
                        1.0
                    } else {
                        0.0
                    },
                    1.0,
                )
                .group_motion(rune::Anim::INSTANT, rune::Anim::INSTANT),
        );
    let reactions = (!m.reactions.is_empty()).then(|| {
        row().key("reactions").flex_wrap().gap(6.0).children(
            m.reactions
                .iter()
                .enumerate()
                .map(|(i, r)| reaction_pill::<S>(p, v, m, i, r, surface)),
        )
    });
    let editing = v.edit_box.message_id.is_some_and(|id| m.is_own(id));
    let body = if editing {
        edit_area::<S>(p, v, surface)
    } else if v.open_channel_view().is_some() {
        cut_start(render_doc::<S>(v, p, m))
    } else {
        render_doc::<S>(v, p, m)
    };
    let confirm = v
        .confirm_delete
        .filter(|id| m.is_own(*id))
        .map(|id| confirm_delete_row::<S>(p, tr, id));
    let badge = v
        .is_feed_view()
        .then(|| conversation_badge::<S>(p, tr, m, surface));
    let starts_new = v.conversation.key.is_some() && v.new_messages_start == Some(m.id);
    let divider = starts_new.then(|| new_messages_divider(p, tr));
    let article = col()
        .key(format!("msg-{}", m.id.0))
        .role("article")
        .label(m.sender.clone())
        .a11y_selected(selected)
        .w_full()
        .gap(4.0)
        .px(20.0)
        .py(6.0)
        .hover_group()
        .fill(if selected {
            p.raised
        } else {
            Color::TRANSPARENT
        })
        .children(divider)
        .children(badge)
        .child(header)
        .children(confirm)
        .child(body)
        .children(
            m.widget
                .as_ref()
                .map(|w| widget_card::<S>(p, v, m, w, surface)),
        )
        .children(reactions);
    if selected {
        article
    } else {
        article
            .hover(p.raised.alpha(0.35))
            .hover_motion(rune::Anim::INSTANT, rune::Anim::INSTANT)
    }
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
    match url.and_then(|url| v.media.pixels(url)) {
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
    surface: Color,
) -> El {
    let tr = v.tr();
    let fill = if r.reacted_by_me {
        p.accent.alpha(0.2)
    } else {
        surface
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
    let pill = row()
        .key(format!("rx-{i}"))
        .label(label)
        .help(format!(":{}: {}", r.emoji_name, r.reactors));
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

fn load_older_row<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let loading = v.active_view == Some(ActiveView::CombinedFeed) && v.feed_loading_older;
    let label = if loading {
        t!(tr, "feed.loading")
    } else {
        t!(tr, "message.load_older")
    };
    row()
        .key("load-older")
        .w_full()
        .py(8.0)
        .justify_center()
        .child(
            el().key("button")
                .role("button")
                .label(label)
                .h(28.0)
                .px(12.0)
                .radius(14.0)
                .center()
                .fill(p.raised)
                .hover(p.hairline)
                .on_press(|s: &mut S| {
                    let v = s.view_state_mut();
                    if v.active_view == Some(ActiveView::CombinedFeed) {
                        if !v.feed_loading_older {
                            v.push_action(UiAction::LoadOlderFeed);
                        }
                        return;
                    }
                    let (Some(conversation), Some(first)) =
                        (v.conversation.key.clone(), v.conversation.messages.first())
                    else {
                        return;
                    };
                    let before_id = first.id;
                    v.push_action(UiAction::LoadOlderMessages {
                        conversation,
                        before_id,
                    });
                })
                .child(
                    text(label)
                        .key("text")
                        .font(SMALL)
                        .color(p.text_muted)
                        .a11y_hidden(),
                ),
        )
}

/// The message on its way in row `i` of the message list, after the messages.
fn outbox_row_at(v: &PiluzViewState, i: usize) -> Option<&OutboxRow> {
    let i = i.checked_sub(1 + v.conversation.messages.len())?;
    v.conversation.outbox.get(i)
}

/// Row keys of the virtual message list: the "Load older" row, then one per message, then one per
/// message on its way. Two Organizations can use the same message ID, so another Account's rows
/// carry its ID as well.
fn message_list_key<S: HasViewState>(s: &S, i: usize) -> Cow<'_, str> {
    let v = s.view_state();
    let messages = &v.conversation.messages;
    match i.checked_sub(1).and_then(|j| messages.get(j)) {
        Some(m) => Cow::Owned(m.list_key()),
        None if i == 0 => Cow::Borrowed("older"),
        None => Cow::Owned(match outbox_row_at(v, i) {
            Some(row) => row.list_key(),
            None => format!("gone-{i}"),
        }),
    }
}

/// A message on its way: dimmed, with what is happening to it, and with buttons once the user can
/// do something about it. Its text is the Markdown source, as only the server renders it.
fn outbox_row<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    entry: &OutboxRow,
    now: LocalTime,
) -> El {
    let tr = v.tr();
    let failed = entry.status.is_failed();
    let status = match &entry.status {
        OutboxStatus::Sending => Some(t!(tr, "composer.sending").to_owned()),
        OutboxStatus::Queued => Some(t!(tr, "message.queued").to_owned()),
        OutboxStatus::Checking => Some(t!(tr, "message.checking").to_owned()),
        OutboxStatus::NoAnswer => Some(t!(tr, "message.no_answer").to_owned()),
        OutboxStatus::MaybeSent => Some(t!(tr, "message.maybe_sent").to_owned()),
        OutboxStatus::Refused(error) => Some(t!(tr, "message.not_sent", error = error)),
        OutboxStatus::Sent => None,
    };
    let status = status.map(|status| {
        row()
            .key("status")
            .role(if failed { "alert" } else { "status" })
            .label(status.clone())
            .shrink()
            .min_w(0.0)
            .child(
                text(status)
                    .key("text")
                    .font(SMALL)
                    .color(if failed { p.text } else { p.text_muted })
                    .wrap_anywhere()
                    .a11y_hidden(),
            )
    });
    // Several rows can have the same buttons, so each names its message.
    let start: String = entry.text.chars().take(40).collect();
    let button = |key, shown: &str, action: UiAction| {
        action_button(p, key, shown, &name_for(shown, &start)).on_press(push_action::<S>(action))
    };
    let retry = failed.then(|| {
        let action = UiAction::RetryOutboxEntry(entry.local_id.clone());
        button("retry", t!(tr, "composer.retry"), action)
    });
    let cancel = entry.can_cancel.then(|| {
        let action = UiAction::CancelOutboxEntry(entry.local_id.clone());
        button("cancel", t!(tr, "composer.cancel"), action)
    });
    col()
        .key(entry.list_key())
        .role("article")
        .label(entry.sender.clone())
        .w_full()
        .gap(4.0)
        .px(20.0)
        .py(6.0)
        .child(
            row()
                .key("meta")
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    text(entry.sender.clone())
                        .key("sender")
                        .font(HEADING)
                        .color(p.text_muted)
                        .dir(Direction::Auto)
                        .shrink()
                        .min_w(0.0)
                        .truncate(),
                )
                .child(
                    text(format_message_time_at(
                        tr,
                        entry.timestamp,
                        now,
                        v.timestamp_tz,
                    ))
                    .key("time")
                    .font(SMALL)
                    .color(p.text_faint)
                    .shrink_by(0.0),
                ),
        )
        .child(
            text(entry.text.clone())
                .key("body")
                .font(BODY)
                .color(p.text_muted)
                .dir(Direction::Auto)
                .w_full()
                .wrap_anywhere(),
        )
        .children(
            (status.is_some() || retry.is_some() || cancel.is_some()).then(|| {
                row()
                    .key("delivery")
                    .w_full()
                    .flex_wrap()
                    .gap(8.0)
                    .center_y()
                    .children(status)
                    .children(retry)
                    .children(cancel)
            }),
        )
}

fn message_list_row<S: HasViewState>(
    s: &S,
    p: Palette,
    i: usize,
    now: LocalTime,
    now_secs: i64,
    compact_name_width: Option<f32>,
    touch: bool,
) -> El {
    let v = s.view_state();
    if i == 0 {
        // The list holds on to the first row in view when others are put above it. That must be a
        // message: held on to, this row would leave the reader at the oldest one just loaded.
        let show_older = v.conversation.has_older
            && (v.conversation.key.is_some() || v.active_view == Some(ActiveView::CombinedFeed));
        return if !show_older {
            el().key("older").h(0.0).no_scroll_anchor()
        } else {
            load_older_row::<S>(&p, v).no_scroll_anchor()
        };
    }
    match v.conversation.messages.get(i - 1) {
        Some(m) => match compact_name_width {
            Some(name_width) => {
                crate::channel_view::compact_message_row::<S>(&p, v, m, now_secs, name_width)
            }
            None => message_row::<S>(&p, v, m, now, touch),
        },
        None => match outbox_row_at(v, i) {
            Some(row) => outbox_row::<S>(&p, v, row, now),
            None => el().h(0.0),
        },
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
        let body = if v.conversation.found_oldest {
            t!(tr, "empty.no_messages_loaded_body")
        } else {
            t!(tr, "empty.no_messages_body")
        };
        (t!(tr, "empty.no_messages"), body)
    } else if v.status.has_accounts {
        (t!(tr, "header.no_conversation"), t!(tr, "empty.pick_body"))
    } else {
        (t!(tr, "empty.nothing"), t!(tr, "empty.nothing_body"))
    };
    crate::virtual_views::pane_message(p, "empty-state", title, body)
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

/// One clock reading for a whole list, so its rows agree on what "today" is.
fn list_time(v: &PiluzViewState) -> LocalTime {
    let now_secs = v.timestamp_now_secs.unwrap_or_else(current_unix_secs);
    civil_time(now_secs.saturating_mul(1000), v.timestamp_tz)
}

pub(crate) fn message_list<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    main_width: f32,
    touch: bool,
) -> El {
    let now_secs = v.timestamp_now_secs.unwrap_or_else(current_unix_secs);
    let now = civil_time(now_secs.saturating_mul(1000), v.timestamp_tz);
    let palette = *p;
    let one_line = v.lists_compactly();
    let name_width = v.compact_topic_name_width_in(main_width);
    let compact_name_width = one_line.then_some(name_width);
    let version =
        crate::channel_view::compact_list_version(v, palette.is_dark, one_line, name_width);
    let list = col()
        .key(MESSAGE_LIST)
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
                    1 + v.conversation.messages.len() + v.conversation.outbox.len(),
                    if one_line {
                        crate::channel_view::COMPACT_ROW
                    } else {
                        ESTIMATED_ROW
                    },
                    message_list_key::<S>,
                    move |s: &S, i| {
                        message_list_row::<S>(
                            s,
                            palette,
                            i,
                            now,
                            now_secs,
                            compact_name_width,
                            touch,
                        )
                    },
                )
                .virtual_rows_version(version)
                .on_visible_rows_detail::<S>(note_visible_rows::<S>),
        );
    let divider = one_line
        .then(|| {
            crate::pane_resize::compact_topic_divider::<S>(
                p,
                v,
                main_width,
                v.conversation.messages.len() as f32 * crate::channel_view::COMPACT_ROW,
            )
        })
        .flatten();
    // Rune keeps the scroll offset and the height the rows grow from under the list's path. Each
    // view gets its own, or a short Conversation would start where the end of the feed before it
    // was and glide up from there.
    col()
        .key(format!("list-{}", v.list_epoch))
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .child(list)
        .children(divider)
}

/// The title of the pane. In a Topic, the Channel's name in it goes to the Channel.
fn pane_title<S: HasViewState>(p: &Palette, v: &PiluzViewState, title: String) -> El {
    let line = |shown: String| {
        text(shown)
            .key("title")
            .font(HEADING)
            .color(p.text)
            .dir(Direction::Auto)
            .truncate()
    };
    let Some((channel_id, name, topic)) = crate::channel_view::parent_channel(v) else {
        return line(title);
    };
    let hashed = format!("#{name}");
    let help = t!(v.tr(), "channel.show_topics");
    row()
        .key("crumbs")
        .w_full()
        .center_y()
        .child(
            row()
                .key("open-channel")
                .role("link")
                .label(hashed.clone())
                .help(help)
                .h(24.0)
                .min_w(24.0)
                .max_w_frac(0.5)
                .shrink()
                // The text lines up with where it is without the room for its hover.
                .ml(-6.0)
                .px(6.0)
                .center_y()
                .radius(6.0)
                .hover(p.raised)
                .on_press(back_to_channel::<S>(channel_id))
                .child(
                    text(hashed)
                        .key("name")
                        .font(HEADING)
                        .color(p.accent)
                        .dir(Direction::Auto)
                        .min_w(0.0)
                        .truncate()
                        .a11y_hidden(),
                ),
        )
        .child(
            line(format!("› {}", display_topic(v.tr(), topic)))
                .grow(1.0)
                .min_w(0.0),
        )
}

/// The pane's title and controls. In a `compact` pane the search field has a line of its own.
fn conversation_header<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    compact: bool,
    sidebar_shown: bool,
) -> El {
    let tr = v.tr();
    let conv = &v.conversation;
    let title = conv_label(v);
    let mark_read = conv.key.clone().filter(|_| conv.unread > 0).map(|key| {
        let shown = t!(tr, "sidebar.mark_read");
        header_button(p, "mark-read", shown, &name_for(shown, &conv.title))
            .on_press(push_action::<S>(UiAction::MarkConversationRead(key)))
    });
    let open_channel = v
        .open_channel_view()
        .filter(|id| v.channel_name(*id).is_some());
    let mark_read = mark_read.or_else(|| {
        let id = open_channel.filter(|_| conv.unread > 0)?;
        let shown = t!(tr, "sidebar.mark_read");
        let button = header_button(p, "mark-read", shown, &name_for(shown, &conv.title));
        Some(button.on_press(push_action::<S>(UiAction::MarkChannelRead(id))))
    });
    let new_topic = open_channel.map(|_| {
        let shown = t!(tr, "sidebar.new_topic");
        header_button(p, "new-topic-here", shown, &name_for(shown, &conv.title)).on_press(
            |s: &mut S, tx: &mut Tx| {
                shortcuts::new_topic(s.view_state_mut(), tx);
            },
        )
    });
    let density = v.supports_compact_list().then(|| {
        let shown = t!(tr, "channel.compact");
        let on = v.shared.prefs.compact_topics;
        toggle_button(p, "compact-topics", shown, on)
            .label(name_for(shown, &conv.title))
            .help(t!(tr, "settings.compact_topics_hint"))
            .on_press(move |s: &mut S| s.view_state_mut().list_topics_compactly(!on))
    });
    let mute = shortcuts::topic_mute_action(v).map(|action| {
        let shown = if conv.topic_muted {
            t!(tr, "header.unmute")
        } else {
            t!(tr, "header.mute")
        };
        let label = name_for(shown, &conv.title);
        // A picture takes the same room in every language and leaves the rest to the title.
        let size = (32.0, 24.0);
        let muted = conv.topic_muted;
        mute_button(p, "toggle-topic-mute", &label, shown, muted, size)
            .radius(6.0)
            .on_press(push_action::<S>(action))
    });
    let search = v.status.has_accounts.then(|| search_bar::<S>(p, v));
    let controls = row()
        .gap(8.0)
        .center_y()
        .children((!sidebar_shown).then(|| sidebar_toggle::<S>(p, tr, false)))
        .child(
            col()
                .key("heading")
                .role("heading")
                .label(title.clone())
                .grow(1.0)
                .min_w(if compact { 96.0 } else { 160.0 })
                .child(pane_title::<S>(p, v, title)),
        )
        .children(density)
        .children(new_topic)
        .children(mark_read)
        .children(mute);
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
    let reminder = composer::reminder_banner::<S>(p, v)
        .map(|banner| overlay("reminder-overlay").child(banner));
    [
        jump,
        typing,
        picker,
        signed_out,
        load_error,
        reminder,
        write_error,
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn conversation<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    main_width: f32,
    sidebar_shown: bool,
    touch: bool,
) -> El {
    let compact = main_width < COMPACT_HEADER;
    let conv = &v.conversation;
    let body = match &v.active_view {
        Some(ActiveView::Channel(id)) => {
            channel_view::<S>(p, v, *id, main_width, list_time(v), touch)
        }
        Some(ActiveView::Unread) => unread_view::<S>(p, v),
        Some(ActiveView::Drafts) => drafts_view::<S>(p, v),
        _ if v.is_feed_view() && conv.messages.is_empty() => feed_empty(p, v),
        _ if conv.messages.is_empty() && conv.outbox.is_empty() => empty_state(p, v),
        _ => message_list::<S>(p, v, main_width, touch),
    };
    let local_badge = v.is_feed_view().then(|| local_search_badge(p, v)).flatten();
    let notes = if v.is_feed_view() {
        local_search_notes(p, v)
    } else {
        Vec::new()
    };
    let scope = search_scope::<S>(p, v);

    let composer = (!v.hides_composer()).then(|| composer::composer::<S>(p, v));
    let pane = col()
        .key("conversation")
        .role("main")
        .label(conv_label(v))
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(p.pane_content)
        .on_drop_files(composer::drop_files::<S>)
        .child(conversation_header::<S>(p, v, compact, sidebar_shown))
        .children(scope)
        .children(local_badge)
        .children(notes)
        .child(body)
        .children(pane_overlays::<S>(p, v))
        .children(composer);
    p.apply_pane_blur(pane)
}

/// The Conversation pane's accessible name: the open Conversation or view, else the pane's
/// empty-state title.
fn conv_label(v: &PiluzViewState) -> String {
    let tr = v.tr();
    match (&v.active_view, &v.conversation.key) {
        (_, Some(_)) | (Some(ActiveView::Channel(_)), None) => v.conversation.title.clone(),
        (Some(view), None) => view_title(tr, view).to_owned(),
        (None, None) => t!(tr, "header.no_conversation").to_owned(),
    }
}

/// The status bar's update notice. Clicking it only sets
/// [`PiluzViewState::pending_open_update`] or [`PiluzViewState::pending_install_update`]; `app`
/// checks the release-notes URL and opens it, or installs the release. It is plain text when there
/// is nothing to do: no release notes to open, or a release that was rolled back.
pub(crate) fn update_button<S: HasViewState>(p: &Palette, tr: Tr, update: &UpdateNotice) -> El {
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
        UpdateInstall::Ready | UpdateInstall::RestartFailed => {
            with_version(t!(tr, "status.update_restart"))
        }
        UpdateInstall::Restarting => with_version(t!(tr, "status.update_restarting")),
        UpdateInstall::Downloading(progress) => {
            let shown = match progress {
                UpdateProgress {
                    step: UpdateStep::Preparing,
                    ..
                } => t!(tr, "status.update_preparing").to_owned(),
                UpdateProgress {
                    percent: Some(percent),
                    ..
                } => t!(tr, "status.update_progress", percent = usize::from(percent)),
                UpdateProgress { percent: None, .. } => {
                    t!(tr, "status.update_downloading").to_owned()
                }
            };
            return progress_pill(p, &shown, &format!("{shown}, {named}"), progress.percent);
        }
    };
    let manual = update.install == UpdateInstall::Manual;
    let inert =
        update.install == UpdateInstall::RolledBack || (manual && update.notes_url.is_none());
    let busy = update.install == UpdateInstall::Restarting;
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
            v.push_intent(HostIntent::Update(UpdateIntent::OpenNotes));
        } else {
            v.push_intent(HostIntent::Update(UpdateIntent::Install));
        }
    })
}

/// Fades in and out, for work whose length is unknown. Reduced motion holds it still.
const PULSE: Cycle = Cycle {
    period: 1.4,
    phase: 0.0,
    stops: &[(0.0, 0.25), (0.5, 1.0), (1.0, 0.25)],
    still: 0.6,
    fps: 30.0,
};

/// Minimum width of the update progress pill so proportional percentage digits do not shift
/// adjacent status bar buttons while downloading or preparing.
const UPDATE_PROGRESS_MIN_W: f32 = 240.0;

/// The update notice while the release is downloaded and prepared: text over a bar that fills up,
/// or that fades in and out without a `percent`.
fn progress_pill(p: &Palette, shown: &str, label: &str, percent: Option<u8>) -> El {
    let bar = row().key("bar").w_full().h(3.0).a11y_hidden();
    let bar = match percent {
        Some(percent) => {
            let done = f32::from(percent.min(100));
            bar.child(
                el().key("done")
                    .h_full()
                    .min_w(0.0)
                    .grow(done)
                    .fill(p.accent),
            )
            .child(el().key("rest").h_full().min_w(0.0).grow(100.0 - done))
        }
        None => bar.child(
            el().key("pulse")
                .h_full()
                .grow(1.0)
                .fill(p.accent)
                .cycle(PULSE),
        ),
    };
    col()
        .key("update-available")
        .role("progressbar")
        .label(label.to_owned())
        .range_value(percent.map_or(f64::NAN, f64::from), 0.0, 100.0)
        .h(24.0)
        .min_w(UPDATE_PROGRESS_MIN_W)
        .px(10.0)
        .radius(6.0)
        .center()
        .fill(p.raised)
        .child(
            text(shown.to_owned())
                .key("text")
                .font(SMALL)
                .color(p.text)
                .a11y_hidden(),
        )
        .child(bar)
}

/// Stops the download of an update.
pub(crate) fn update_cancel_button<S: HasViewState>(
    p: &Palette,
    tr: Tr,
    update: &UpdateNotice,
) -> Option<El> {
    if !matches!(update.install, UpdateInstall::Downloading(_)) {
        return None;
    }
    let shown = t!(tr, "composer.cancel");
    let named = t!(tr, "status.update", version = update.version);
    Some(
        action_button(p, "update-cancel", shown, &name_for(shown, &named)).on_press(|s: &mut S| {
            s.view_state_mut()
                .push_intent(HostIntent::Update(UpdateIntent::CancelDownload));
        }),
    )
}

/// Opens the release notes of an update whose notice does something else.
pub(crate) fn update_notes_button<S: HasViewState>(
    p: &Palette,
    tr: Tr,
    update: &UpdateNotice,
) -> Option<El> {
    if update.install == UpdateInstall::Manual || update.notes_url.is_none() {
        return None;
    }
    let label = t!(tr, "status.update_notes");
    Some(
        action_button(p, "update-notes", label, label).on_press(|s: &mut S| {
            s.view_state_mut()
                .push_intent(HostIntent::Update(UpdateIntent::OpenNotes));
        }),
    )
}

/// Why the update is not installed, until the user dismisses it.
pub(crate) fn update_error_message(v: &PiluzViewState) -> Option<String> {
    let update = v.shared.available_update.as_ref()?;
    let version = &update.version;
    match update.install {
        UpdateInstall::Failed => Some(t!(v.tr(), "status.update_failed").to_owned()),
        UpdateInstall::RestartFailed => Some(t!(v.tr(), "status.update_restart_failed").to_owned()),
        UpdateInstall::RolledBack if v.shared.dismissed_rollback.as_ref() != Some(version) => {
            Some(t!(v.tr(), "status.update_rolled_back", version = version))
        }
        _ => None,
    }
}

/// The update to announce under the panes: none before the first sign-in or over the login form.
fn announced_update(v: &PiluzViewState) -> Option<&UpdateNotice> {
    v.shared
        .available_update
        .as_ref()
        .filter(|_| v.status.has_accounts && !v.login.open)
}

/// Says that installing the update failed, which the notice in the status bar tries again, or that
/// the release was rolled back.
fn update_error<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> Option<El> {
    announced_update(v)?;
    let message = update_error_message(v)?;
    let dismiss = t!(v.tr(), "composer.dismiss");
    let banner = composer::banner(p, "update-error", "alert", &message, true).child(
        composer::small_button(p, "dismiss", dismiss, dismiss, false).on_press(|s: &mut S| {
            let v = s.view_state_mut();
            v.dismiss_update_error();
            v.push_intent(HostIntent::Update(UpdateIntent::DismissError));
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

/// Shown once signed in (outside the login form) so the quiet MCP indicator and setup help stay
/// reachable even when the connection is healthy and no update is waiting. A refused sign-in keeps
/// its banner over the composer and leaves the connection label out of this bar.
fn status_bar<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> Option<El> {
    use zmodel::ConnectionState;
    let tr = v.tr();
    let status = &v.status;
    if !status.has_accounts || v.login.open {
        return None;
    }
    let lost =
        status.connection != ConnectionState::Connected && composer::sign_in_prompt(v).is_none();
    let update = announced_update(v);
    let label = match update {
        _ if lost => status.label_tr(tr),
        Some(update) => t!(tr, "status.update", version = update.version),
        None => t!(tr, "mcp.label").to_owned(),
    };
    let notes = update.and_then(|u| update_notes_button::<S>(p, tr, u));
    let cancel = update.and_then(|u| update_cancel_button::<S>(p, tr, u));
    let update = update.map(|u| update_button::<S>(p, tr, u));
    let mcp = crate::mcp_status::mcp_indicator::<S>(p, v);
    let connection = lost.then(|| {
        let dot = match status.connection {
            ConnectionState::Connecting | ConnectionState::Backoff { .. } => p.warning,
            _ => p.offline,
        };
        row()
            .key("connection")
            .max_w_full()
            .shrink()
            .min_w(0.0)
            .gap(8.0)
            .center_y()
            .child(el().key("dot").size(8.0, 8.0).radius(4.0).fill(dot))
            .child(
                text(label.clone())
                    .key("label")
                    .font(SMALL)
                    .color(p.text_muted)
                    .truncate()
                    .a11y_hidden(),
            )
    });
    Some(
        row()
            .key("status-bar")
            .role("status")
            .label(label)
            .w_full()
            // A narrow window puts the update's buttons under a lost connection's text.
            .min_h(STATUS_HEIGHT)
            .flex_wrap()
            .shrink_by(0.0)
            .px(12.0)
            .py(2.0)
            .gap(10.0)
            .center_y()
            .fill(p.pane_sidebar)
            .border_sides([1.0, 0.0, 0.0, 0.0], p.hairline)
            .children(connection)
            .child(mcp)
            .child(
                row()
                    .key("status-right")
                    .grow(1.0)
                    .justify_end()
                    .flex_wrap()
                    .max_w_full()
                    .gap(10.0)
                    .center_y()
                    .children(notes)
                    .children(cancel)
                    .children(update),
            ),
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
