//! The window layout: Organization rail, sidebar, Conversation pane, and status bar.

use std::borrow::Cow;

use rune::{
    Align, Color, Cx, El, GrowthSpec, ScrollSpec, TextEdit, Tx, VisibleRows, col, el, row, text,
    text_input,
};
use zmodel::{ActiveView, ConversationKey, UiAction};

use crate::composer::{self, ComposerMode, EmojiPickerTarget, action_button};

use crate::login::login_view;
use crate::render_doc::{decode_unicode_emoji, render_doc};
use crate::shortcuts;
use crate::state::{
    ChannelRow, DmRow, HasViewState, MessageRow, OrgRailItem, PiluzViewState, ReactionPill,
};
use crate::theme::{
    self, BODY, HEADER_HEIGHT, HEADING, MONOGRAM, Palette, RAIL_WIDTH, SECTION, SIDEBAR_WIDTH,
    SMALL, STATUS_HEIGHT, TITLE,
};
use crate::virtual_views::{
    composer_hint, conversation_badge, feed_empty, inbox_view, local_search_badge, search_bar,
    shortcuts_help, toggle_button, views_section,
};
use crate::widget::widget_card;

/// Estimated message row height for rows the virtual list has not measured yet.
const ESTIMATED_ROW: f32 = 72.0;

/// Root view for the main window. Works with any host state that holds a [`PiluzViewState`].
pub fn view<S: HasViewState>(state: &S, _cx: &mut Cx<S>) -> El {
    let v = state.view_state();
    let p = theme::dark();
    let panes = row()
        .key("panes")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(org_rail::<S>(&p, v));
    let panes = if v.login.open {
        panes.child(login_view::<S>(&p, v))
    } else {
        panes
            .child(sidebar::<S>(&p, v))
            .child(conversation::<S>(&p, v))
    };
    let help = v.show_shortcuts_help.then(|| shortcuts_help::<S>(&p));
    col()
        .key("window")
        .role("window")
        .label("Piluz")
        .w_full()
        .h_full()
        .fill(p.window)
        .on_key_preview(shortcuts::preview_key::<S>)
        .key_layer(shortcuts::layer_key::<S>)
        .child(panes)
        .child(status_bar(&p, v))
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
    move |s: &mut S| {
        let v = s.view_state_mut();
        if matches!(v.composer.mode, Some(ComposerMode::NewTopic { .. })) {
            v.leave_new_topic();
        }
        v.pending_actions
            .push(UiAction::OpenConversation(key.clone()));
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

/// `HH:MM` in UTC for Unix seconds.
pub(crate) fn format_hh_mm(timestamp: i64) -> String {
    let secs = timestamp.rem_euclid(86_400);
    format!("{:02}:{:02}", secs / 3_600, (secs % 3_600) / 60)
}

fn org_rail<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let monogram = el()
        .key("monogram")
        .role("img")
        .label("Piluz")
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
    let tiles = v.organizations.iter().map(|o| org_tile::<S>(p, o));
    let add = el()
        .key("add-org")
        .role("button")
        .label("Add Organization")
        .checked(v.login.open)
        .size(40.0, 40.0)
        .radius(12.0)
        .center()
        .border(1.0, p.hairline)
        .hover(p.raised)
        .on_press(|s: &mut S| {
            let login = &mut s.view_state_mut().login;
            login.open = true;
            login.error = None;
        })
        .child(
            text("+")
                .key("plus")
                .font(TITLE)
                .color(p.text_muted)
                .a11y_hidden(),
        );
    col()
        .key("org-rail")
        .role("navigation")
        .label("Organizations")
        .w(RAIL_WIDTH)
        .h_full()
        .pt(12.0)
        .gap(10.0)
        .items_center()
        .fill(p.rail)
        .border_sides([0.0, 1.0, 0.0, 0.0], p.hairline)
        .child(monogram)
        .child(el().key("rail-divider").w(24.0).h(1.0).fill(p.hairline))
        .children(tiles)
        .child(add)
}

fn org_tile<S: HasViewState>(p: &Palette, org: &OrgRailItem) -> El {
    let id = org.account_id.clone();
    el().key(format!("org-{}", org.account_id))
        .role("button")
        .label(org.name.clone())
        .help(org.name.clone())
        .checked(org.active)
        .size(40.0, 40.0)
        .radius(if org.active { 12.0 } else { 20.0 })
        .center()
        .fill(if org.active { p.raised } else { p.sidebar })
        .hover(p.hairline)
        .on_press(move |s: &mut S| {
            let v = s.view_state_mut();
            v.login.open = false;
            v.pending_actions.push(UiAction::SelectAccount(id.clone()));
        })
        .child(
            text(org.initials.clone())
                .key("initials")
                .font(HEADING)
                .color(p.text)
                .a11y_hidden(),
        )
        .children((org.unread > 0).then(|| {
            el().key("unread")
                .absolute(24.0, -4.0)
                .h(16.0)
                .min_w(16.0)
                .px(4.0)
                .radius(8.0)
                .center()
                .fill(p.accent)
                .role("status")
                .label(format!("{} unread", org.unread))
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
fn badge_count(n: usize) -> String {
    if n > 99 {
        "99+".to_owned()
    } else {
        n.to_string()
    }
}

pub(crate) fn section_label(p: &Palette, key: &'static str, label: &'static str) -> El {
    text(label)
        .key(key)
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

pub(crate) fn unread_badge(p: &Palette, count: usize) -> Option<El> {
    (count > 0).then(|| {
        el().key("unread")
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
    let name_color = if ch.muted { p.text_faint } else { p.text };
    let channel_id = ch.id;
    // Read the UI-local set, not `ch.expanded`: a header click changes the set at once, while
    // the projected row only catches up on the next `sync_from_app_state`.
    let expanded = !v.collapsed_channels.contains(&ch.id);
    let topics = expanded
        .then(|| {
            ch.topics.iter().enumerate().map(move |(i, t)| {
                let key = ConversationKey::channel_topic(channel_id, t.name.clone());
                row()
                    .key(format!("topic-{i}"))
                    .role("button")
                    .label(t.name.clone())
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
                        text(t.name.clone())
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
                    .children(unread_badge(p, if t.muted { 0 } else { t.unread }))
            })
        })
        .into_iter()
        .flatten();
    let channel_name = ch.name.clone();
    let new_topic = expanded.then(|| {
        row()
            .key("new-topic")
            .role("button")
            .label(format!("New topic in #{}", ch.name))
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
                text("+ New topic")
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
            "Mark read",
            &format!("Mark #{} read", ch.name),
        )
        .on_press(push_action::<S>(UiAction::MarkChannelRead(channel_id)))
        .mr(8.0)
    });
    col()
        .key(format!("channel-{}", ch.id.0))
        .child(
            row()
                .key("header")
                .role("button")
                .label(format!("#{}", ch.name))
                .expanded(expanded)
                .h(28.0)
                .px(16.0)
                .gap(8.0)
                .center_y()
                .hover(p.raised)
                .on_press(move |s: &mut S| {
                    let v = s.view_state_mut();
                    let expanded = v.collapsed_channels.remove(&channel_id);
                    if !expanded {
                        v.collapsed_channels.insert(channel_id);
                    }
                    for row in v.sidebar.channels.iter_mut().filter(|c| c.id == channel_id) {
                        row.expanded = expanded;
                    }
                })
                .children(dot)
                .child(
                    text(format!("# {}", ch.name))
                        .key("name")
                        .font(BODY)
                        .color(name_color)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .children(unread_badge(p, ch.unread))
                .children(mark_read),
        )
        .children(topics)
        .children(new_topic)
}

fn dm_row<S: HasViewState>(p: &Palette, i: usize, dm: &DmRow) -> El {
    row()
        .key(format!("dm-{i}"))
        .role("button")
        .label(dm.label.clone())
        .checked(dm.active)
        .h(28.0)
        .px(16.0)
        .center_y()
        .justify_between()
        .fill(if dm.active { p.raised } else { p.sidebar })
        .hover(p.raised)
        .on_press(open_conversation::<S>(dm.key.clone()))
        .child(
            text(dm.label.clone())
                .key("name")
                .font(BODY)
                .color(p.text)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .children(unread_badge(p, dm.unread))
}

fn sidebar<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let s = &v.sidebar;
    let org_name = if s.organization_name.is_empty() {
        "No Organization".to_owned()
    } else {
        s.organization_name.clone()
    };
    let header = col()
        .key("sidebar-header")
        .h(HEADER_HEIGHT)
        .px(16.0)
        .gap(2.0)
        .justify_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], p.hairline)
        .child(text("Piluz").key("app-name").font(TITLE).color(p.text))
        .child(
            text(org_name)
                .key("org-name")
                .font(SMALL)
                .color(p.text_muted),
        );

    // Skeleton bars only stand in before any Organization exists; a connected Organization
    // with nothing to list says so.
    let loading = !v.status.has_accounts;
    let channels: Vec<El> = if s.channels.is_empty() {
        if loading {
            skeleton_rows(p, "channel-skeleton", &[120.0, 92.0, 140.0, 76.0, 108.0])
        } else {
            vec![empty_label(p, "channels-empty", "No channels yet")]
        }
    } else {
        s.channels
            .iter()
            .map(|c| channel_row::<S>(p, v, c))
            .collect()
    };
    let dms: Vec<El> = if s.direct_messages.is_empty() {
        if loading {
            skeleton_rows(p, "dm-skeleton", &[100.0, 132.0, 84.0])
        } else {
            vec![empty_label(p, "dms-empty", "No direct messages yet")]
        }
    } else {
        s.direct_messages
            .iter()
            .enumerate()
            .map(|(i, d)| dm_row::<S>(p, i, d))
            .collect()
    };

    col()
        .key("sidebar")
        .role("navigation")
        .label("Channels and Direct Messages")
        .w(SIDEBAR_WIDTH)
        .h_full()
        .fill(p.sidebar)
        .border_sides([0.0, 1.0, 0.0, 0.0], p.hairline)
        .child(header)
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
                .child(section_label(p, "channels-label", "CHANNELS"))
                .children(channels)
                .child(section_label(p, "dms-label", "DIRECT MESSAGES"))
                .children(dms),
        )
}

fn message_actions<S: HasViewState>(p: &Palette, m: &MessageRow) -> El {
    let id = m.id;
    let star = action_button(
        p,
        "star",
        if m.starred { "★" } else { "☆" },
        if m.starred {
            "Unstar message"
        } else {
            "Star message"
        },
    )
    .checked(m.starred)
    .on_press(push_action::<S>(UiAction::ToggleStar(id)));
    let react =
        action_button(p, "react", "+", "Add reaction").on_press(move |s: &mut S, tx: &mut Tx| {
            s.view_state_mut()
                .open_emoji_picker(EmojiPickerTarget::Reaction(id));
            tx.focus_when_shown("emoji-search", false);
        });
    // `AccountState` has no realm message-editing policy yet, so Edit shows on every own
    // message and the server rejects edits it does not allow.
    let edit = m.is_mine.then(|| {
        action_button(p, "edit", "Edit", "Edit message")
            .on_press(push_action::<S>(UiAction::BeginEditMessage(id)))
    });
    let delete = m.is_mine.then(|| {
        action_button(p, "delete", "Delete", "Delete message").on_press(move |s: &mut S| {
            let v = s.view_state_mut();
            v.confirm_delete = Some(id);
            v.messages_version = v.messages_version.wrapping_add(1);
        })
    });
    row()
        .key("actions")
        .gap(4.0)
        .center_y()
        .child(star)
        .child(react)
        .children(edit)
        .children(delete)
}

fn confirm_delete_row<S: HasViewState>(p: &Palette, id: zmodel::MessageId) -> El {
    let clear = |s: &mut S| {
        let v = s.view_state_mut();
        v.confirm_delete = None;
        v.messages_version = v.messages_version.wrapping_add(1);
    };
    row()
        .key("confirm")
        .role("alertdialog")
        .label("Delete this message?")
        .gap(8.0)
        .px(10.0)
        .py(6.0)
        .center_y()
        .radius(6.0)
        .fill(p.danger.alpha(0.15))
        .border(1.0, p.danger)
        .child(
            text("Delete this message?")
                .key("text")
                .font(SMALL)
                .color(p.text)
                .a11y_hidden(),
        )
        .child(
            action_button(p, "confirm-delete", "Confirm delete", "Confirm delete").on_press(
                move |s: &mut S| {
                    clear(s);
                    s.view_state_mut()
                        .pending_actions
                        .push(UiAction::DeleteMessage(id));
                },
            ),
        )
        .child(action_button(p, "cancel-delete", "Cancel", "Cancel delete").on_press(clear))
}

fn edit_box_text<S: HasViewState>(s: &mut S) -> &mut TextEdit {
    &mut s.view_state_mut().edit_box.text
}

fn edit_area<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let eb = &v.edit_box;
    if eb.loading {
        return text("Loading...")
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
    col()
        .key("edit")
        .w_full()
        .gap(6.0)
        .child(
            text_input(&eb.text, BODY)
                .key("edit-input")
                .label("Edit message")
                .color(p.text)
                .w_full()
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
                        if eb.saving { "Saving..." } else { "Save" },
                        "Save edit",
                    )
                    .disabled(eb.saving)
                    .on_press(save),
                )
                .child(
                    action_button(p, "cancel", "Cancel", "Cancel edit")
                        .on_press(push_action::<S>(UiAction::CancelEditMessage)),
                ),
        )
}

fn message_row<S: HasViewState>(p: &Palette, v: &PiluzViewState, m: &MessageRow) -> El {
    let header = row()
        .key("meta")
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            text(m.sender.clone())
                .key("sender")
                .font(HEADING)
                .color(p.text),
        )
        .child(
            text(format_hh_mm(m.timestamp))
                .key("time")
                .font(SMALL)
                .color(p.text_faint),
        )
        .children(m.last_edit_timestamp.is_some().then(|| {
            text("(edited)")
                .key("edited")
                .font(SMALL)
                .color(p.text_faint)
        }))
        .child(el().key("spacer").grow(1.0))
        .child(message_actions::<S>(p, m));
    let reactions = (!m.reactions.is_empty()).then(|| {
        row().key("reactions").flex_wrap().gap(6.0).children(
            m.reactions
                .iter()
                .enumerate()
                .map(|(i, r)| reaction_pill::<S>(p, m.id, i, r)),
        )
    });
    let editing = v.edit_box.message_id == Some(m.id);
    let body = if editing {
        edit_area::<S>(p, v)
    } else {
        render_doc::<S>(v, p, m.id, &m.body)
    };
    let confirm = (v.confirm_delete == Some(m.id)).then(|| confirm_delete_row::<S>(p, m.id));
    let badge = v.is_feed_view().then(|| conversation_badge::<S>(p, m));
    let selected = v
        .selected_message_index
        .and_then(|i| v.conversation.messages.get(i))
        .is_some_and(|s| s.id == m.id);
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
        .children(m.widget.as_ref().map(|w| widget_card::<S>(p, v, m.id, w)))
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

fn reaction_pill<S: HasViewState>(
    p: &Palette,
    message_id: zmodel::MessageId,
    i: usize,
    r: &ReactionPill,
) -> El {
    let (border, fill) = if r.reacted_by_me {
        (p.accent, p.raised)
    } else {
        (p.hairline, p.sidebar)
    };
    let mut label = format!("{} reaction, {}", r.emoji_name, r.count);
    if r.reacted_by_me {
        label.push_str(", you reacted");
    }
    let action = UiAction::ToggleReaction {
        message_id,
        emoji_name: r.emoji_name.clone(),
        emoji_code: r.emoji_code.clone(),
        reaction_type: r.reaction_type.clone(),
    };
    row()
        .key(format!("rx-{i}"))
        .role("button")
        .label(label)
        .checked(r.reacted_by_me)
        .hover(p.hairline)
        .on_press(push_action::<S>(action))
        .h(24.0)
        .min_w(24.0)
        .px(8.0)
        .gap(4.0)
        .radius(12.0)
        .center_y()
        .border(1.0, border)
        .fill(fill)
        .child(
            text(reaction_emoji(r))
                .key("emoji")
                .font(SMALL)
                .color(p.text)
                .a11y_hidden(),
        )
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

fn load_older_row<S: HasViewState>(p: &Palette) -> El {
    row()
        .key("load-older")
        .w_full()
        .py(8.0)
        .justify_center()
        .child(
            el().key("button")
                .role("button")
                .label("Load older messages")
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
                    text("Load older messages")
                        .key("text")
                        .font(SMALL)
                        .color(p.text_muted)
                        .a11y_hidden(),
                ),
        )
}

/// Row keys of the virtual message list: the "Load older" row, then one per message.
fn message_list_key<S: HasViewState>(s: &S, i: usize) -> Cow<'_, str> {
    let messages = &s.view_state().conversation.messages;
    match i.checked_sub(1).and_then(|j| messages.get(j)) {
        Some(m) => Cow::Owned(format!("m{}", m.id.0)),
        None if i == 0 => Cow::Borrowed("older"),
        None => Cow::Owned(format!("gone-{i}")),
    }
}

fn message_list_row<S: HasViewState>(s: &S, i: usize) -> El {
    let v = s.view_state();
    let p = theme::dark();
    if i == 0 {
        if v.conversation.key.is_none() {
            return el().key("older").h(0.0);
        }
        return load_older_row::<S>(&p);
    }
    match v.conversation.messages.get(i - 1) {
        Some(m) => message_row::<S>(&p, v, m),
        None => el().h(0.0),
    }
}

fn empty_state(p: &Palette, v: &PiluzViewState) -> El {
    let (title, body) = if v.conversation.key.is_some() {
        (
            "No messages yet",
            "Messages appear here once they load from the server or the local copy.",
        )
    } else if v.status.has_accounts {
        (
            "No Conversation selected",
            "Pick a Topic or Direct Message from the sidebar.",
        )
    } else {
        (
            "Nothing here yet",
            "Add an Organization to start reading. Piluz keeps a local copy, so saved messages stay readable offline.",
        )
    };
    col()
        .key("empty-state")
        .grow(1.0)
        .min_h(0.0)
        .center()
        .gap(8.0)
        .child(text(title).key("title").font(TITLE).color(p.text))
        .child(
            text(body)
                .key("body")
                .w(360.0)
                .wrap()
                .align(Align::Center)
                .font(BODY)
                .color(p.text_muted),
        )
}

/// Hands the visible rows to [`PiluzViewState::record_visible_rows`] and tells the host when
/// that queued unread messages. Returns false, as this is bookkeeping the view does not draw,
/// so no frame or rebuild follows.
fn note_visible_rows<S: HasViewState>(s: &mut S, rows: VisibleRows) -> bool {
    if s.view_state_mut().record_visible_rows(rows) {
        s.on_seen_messages_queued();
    }
    false
}

fn message_list<S: HasViewState>(v: &PiluzViewState) -> El {
    col()
        .key("messages")
        .role("log")
        .label("Messages")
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
                    message_list_row::<S>,
                )
                .virtual_rows_version(v.messages_version)
                .on_visible_rows_detail::<S>(note_visible_rows::<S>),
        )
}

fn conversation_header<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let conv = &v.conversation;
    let in_view = v.active_view.is_some() && conv.key.is_none();
    let (title, subtitle) = if conv.key.is_some() || in_view {
        let subtitle = match (&v.active_view, conv.messages.len()) {
            (Some(ActiveView::Inbox), _) => match v.inbox.len() {
                1 => "1 unread Conversation".to_owned(),
                n => format!("{n} unread Conversations"),
            },
            (_, 1) => "1 message loaded".to_owned(),
            (_, n) => format!("{n} messages loaded"),
        };
        (conv.title.clone(), subtitle)
    } else {
        (
            "No Conversation selected".to_owned(),
            "Pick a Channel, Topic, or Direct Message".to_owned(),
        )
    };
    let mark_read = conv.key.clone().filter(|_| conv.unread > 0).map(|key| {
        action_button(p, "mark-read", "Mark read", "Mark Conversation read")
            .on_press(push_action::<S>(UiAction::MarkConversationRead(key)))
    });
    let auto_mark = v.status.has_accounts.then(|| {
        let on = v.auto_mark_read;
        toggle_button(p, "auto-mark-read", "Auto-mark read", on)
            .help(if on {
                "Messages are marked read as you scroll past them"
            } else {
                "Messages stay unread until you mark them"
            })
            .on_press(push_action::<S>(UiAction::SetAutoMarkRead(!on)))
    });
    let search = v.status.has_accounts.then(|| search_bar::<S>(p, v));
    row()
        .key("conversation-header")
        .h(HEADER_HEIGHT)
        .px(20.0)
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], p.hairline)
        .child(
            col()
                .key("heading")
                .role("heading")
                .label(title.clone())
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(title)
                        .key("title")
                        .font(HEADING)
                        .color(p.text)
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
        .children(auto_mark)
        .children(search)
}

fn conversation<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let conv = &v.conversation;
    let body = match &v.active_view {
        Some(ActiveView::Inbox) => inbox_view::<S>(p, v),
        _ if v.is_feed_view() && conv.messages.is_empty() => feed_empty(p, v),
        _ if conv.messages.is_empty() => empty_state(p, v),
        _ => message_list::<S>(v),
    };
    let local_badge = v.is_feed_view().then(|| local_search_badge(p, v)).flatten();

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
    let composer = if v.hides_composer() {
        composer_hint(p)
    } else {
        composer::composer::<S>(p, v)
    };
    // The emoji picker (reactions work in every view) and the write-error banner, outside the
    // composer so the read-only views show them. The wrapper exists only while one is open.
    let overlays: Vec<El> = composer::emoji_picker::<S>(p, v)
        .into_iter()
        .chain(composer::write_error_banner::<S>(p, v))
        .collect();
    let overlays = (!overlays.is_empty()).then(|| {
        col()
            .key("composer-overlays")
            .w_full()
            .px(20.0)
            .pb(6.0)
            .gap(6.0)
            .children(overlays)
    });
    col()
        .key("conversation")
        .role("main")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(p.content)
        .on_drop_files(composer::drop_files::<S>)
        .child(conversation_header::<S>(p, v))
        .children(local_badge)
        .child(body)
        .children(typing)
        .children(overlays)
        .child(composer)
}

fn status_bar(p: &Palette, v: &PiluzViewState) -> El {
    use zmodel::ConnectionState;
    let status = &v.status;
    let dot = match (status.has_accounts, status.connection) {
        (true, ConnectionState::Connected) => p.online,
        (true, ConnectionState::Connecting | ConnectionState::Backoff { .. }) => p.warning,
        _ => p.offline,
    };
    let right = if status.total_unread > 0 {
        format!("{} unread", status.total_unread)
    } else {
        format!("Piluz {}", env!("CARGO_PKG_VERSION"))
    };
    row()
        .key("status-bar")
        .role("status")
        .label(status.label())
        .w_full()
        .h(STATUS_HEIGHT)
        .px(12.0)
        .center_y()
        .justify_between()
        .fill(p.rail)
        .border_sides([1.0, 0.0, 0.0, 0.0], p.hairline)
        .child(
            row()
                .key("connection")
                .gap(8.0)
                .center_y()
                .child(el().key("dot").size(8.0, 8.0).radius(4.0).fill(dot))
                .child(
                    text(status.label())
                        .key("label")
                        .font(SMALL)
                        .color(p.text_muted)
                        .a11y_hidden(),
                ),
        )
        .child(text(right).key("right").font(SMALL).color(p.text_faint))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_utc_hours_and_minutes() {
        assert_eq!(format_hh_mm(0), "00:00");
        assert_eq!(format_hh_mm(1_797_758_100), "09:15");
        assert_eq!(format_hh_mm(-60), "23:59");
    }

    #[test]
    fn parses_only_rrggbb_colors() {
        assert!(parse_hex_color("#76ce90").is_some());
        for bad in ["76ce90", "#fff", "#76ce9g", "#76ce900", ""] {
            assert!(parse_hex_color(bad).is_none(), "{bad:?}");
        }
    }
}
