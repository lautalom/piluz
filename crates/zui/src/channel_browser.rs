//! The "Browse channels" dialog: every Channel of the Organization with buttons to join, mute, and
//! leave it.
//!
//! Joining is not done when the server says so: a `subscription` event makes the change, and only
//! once it has arrived does the Channel count as joined. Until then its button says "Joining...".
//! The Channel may have been renamed or made private meanwhile, and the event has the truth.

use std::collections::BTreeSet;
use std::fmt;
use std::rc::Rc;

use rune::{
    Align, Color, Direction, El, GrowthSpec, Icon, ScrollSpec, TextEdit, Tx, col, el, icon, row,
    text, text_input,
};
use zmodel::{AccountState, ChannelId, ConnectionState, UiAction};

use crate::channel_list::color_dot;
use crate::composer::{action_button, write_error_banner};
use crate::fold::SearchQuery;
use crate::i18n::{Tr, t};
use crate::shortcuts::layer_key;
use crate::state::{HasViewState, PiluzViewState};
use crate::theme::{BODY, BODY_STRONG, HEADING, Palette, SMALL};
use crate::view::{go_to_conversation, name_for, push_action};

const SEARCH: &str = "channel-browser-search";
/// Height of a row whose buttons fit beside its name.
const ESTIMATED_ROW: f32 = 48.0;

static LOCK: Icon = Icon {
    name: "piluz-lock",
    view: 16.0,
    body: r#"<rect x="3.75" y="7" width="8.5" height="6.25" rx="1.5" stroke="currentColor" stroke-width="1.5" fill="none"/><path d="M5.5 7V5.25A2.5 2.5 0 0 1 10.5 5.25V7" stroke="currentColor" stroke-width="1.5" fill="none" stroke-linecap="round"/>"#,
};

/// One Channel in the dialog. `Debug` prints the lengths of its name and description.
#[derive(Clone, PartialEq, Eq)]
pub struct BrowseChannelRow {
    pub id: ChannelId,
    pub name: String,
    pub description: String,
    /// The Channel colour as Zulip sends it, normally `#rrggbb`.
    pub color: Option<String>,
    pub subscribed: bool,
    pub muted: bool,
    /// Private: only its members can let somebody in.
    pub invite_only: bool,
}

impl fmt::Debug for BrowseChannelRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrowseChannelRow")
            .field("id", &self.id)
            .field("name_len", &self.name.len())
            .field("description_len", &self.description.len())
            .field("color", &self.color)
            .field("subscribed", &self.subscribed)
            .field("muted", &self.muted)
            .field("invite_only", &self.invite_only)
            .finish()
    }
}

/// The open dialog. `Debug` prints the length of the search text.
#[derive(Clone, Default)]
pub struct ChannelBrowserState {
    pub search: TextEdit,
    /// The private Channel whose Leave button asked for confirmation.
    pub confirm_leave: Option<ChannelId>,
}

impl fmt::Debug for ChannelBrowserState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChannelBrowserState")
            .field("search_len", &self.search.text.len())
            .field("confirm_leave", &self.confirm_leave)
            .finish()
    }
}

/// The Channels of `acct` the dialog lists, by name.
pub(crate) fn project_channels(acct: &AccountState) -> Vec<BrowseChannelRow> {
    let mut rows: Vec<BrowseChannelRow> = acct
        .channels
        .values()
        .filter(|c| !acct.archived_channels.contains_key(&c.id))
        .map(|c| BrowseChannelRow {
            id: c.id,
            name: c.name.clone(),
            description: c.description.clone(),
            color: c.color.clone(),
            subscribed: c.subscribed,
            muted: c.muted,
            invite_only: c.invite_only,
        })
        .collect();
    rows.sort_by_cached_key(|c| (c.name.to_lowercase(), c.id));
    rows
}

impl PiluzViewState {
    /// Notes what the last events did, once the Channels and the connection are projected: Channels
    /// that were joined are no longer waited for, and one that is gone needs no question about
    /// leaving it. A lost connection may have taken a request with it, so every Channel can be asked
    /// for again.
    pub(crate) fn sync_channel_browser(&mut self) {
        let subscribed: BTreeSet<ChannelId> = self
            .all_channels
            .iter()
            .filter(|c| c.subscribed)
            .map(|c| c.id)
            .collect();
        if matches!(
            self.status.connection,
            ConnectionState::Offline | ConnectionState::Backoff { .. }
        ) {
            self.pending_join.clear();
        }
        self.pending_join.retain(|id| !subscribed.contains(id));
        if let Some(browser) = &mut self.channel_browser {
            browser.confirm_leave.take_if(|id| !subscribed.contains(id));
        }
    }

    /// The server refused to let the user into `channel`, or was never asked. `app` calls this, as
    /// no event follows.
    pub fn channel_join_failed(&mut self, channel: ChannelId) {
        self.pending_join.remove(&channel);
    }
}

/// How well `name` matches, lowest first: from its start, or anywhere in it.
fn tier(name: &str, query: &str) -> Option<bool> {
    name.contains(query).then(|| !name.starts_with(query))
}

/// The Channels whose name, or else whose description, contains `query`, by index. Those whose name
/// starts with it come first.
fn matching(channels: &[BrowseChannelRow], query: &str) -> Vec<usize> {
    let query = query.trim().trim_start_matches('#').trim_start();
    if query.is_empty() {
        return (0..channels.len()).collect();
    }
    let query = SearchQuery::new(query);
    let mut found: Vec<_> = channels
        .iter()
        .enumerate()
        .filter_map(|(i, c)| {
            let by_name = query.rank(&c.name, tier).map(|rank| (false, rank));
            let by_text = || {
                query
                    .rank(&c.description, tier)
                    .map(|_| (true, (true, true)))
            };
            Some((by_name.or_else(by_text)?, i))
        })
        .collect();
    found.sort_unstable();
    found.into_iter().map(|(_, i)| i).collect()
}

/// Opens the dialog with its search field focused.
fn open_browser<S: HasViewState>(s: &mut S, tx: &mut Tx) {
    let v = s.view_state_mut();
    v.emoji_picker = None;
    v.close_dialogs();
    v.channel_browser = Some(ChannelBrowserState::default());
    tx.focus_when_shown(SEARCH, false);
}

/// The sidebar button that opens the dialog.
pub(crate) fn browse_button<S: HasViewState>(p: &Palette, tr: Tr) -> El {
    let label = t!(tr, "sidebar.browse_channels");
    row()
        .key("browse-channels")
        .role("button")
        .label(label)
        .w_full()
        .h(28.0)
        .px(16.0)
        .center_y()
        .hover(p.raised)
        .on_press(open_browser::<S>)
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

fn row_key(id: ChannelId) -> String {
    format!("browse-channel-{}", id.0)
}

/// Takes back the question about leaving a private Channel. Focus inside it goes back to the button
/// that asked. Returns whether there was a question.
pub(crate) fn cancel_leave(v: &mut PiluzViewState, tx: &mut Tx) -> bool {
    let Some(id) = v
        .channel_browser
        .as_mut()
        .and_then(|browser| browser.confirm_leave.take())
    else {
        return false;
    };
    if tx.focus_within("confirm-leave") {
        tx.focus_in(row_key(id), "leave", tx.focus_visible());
    }
    true
}

/// Shows a joined Channel in the sidebar and opens its newest Topic.
fn show_channel(v: &mut PiluzViewState, id: ChannelId, tx: &mut Tx) {
    v.channel_browser = None;
    if let Some(topic) = v.reveal_channel(id) {
        go_to_conversation(v, topic);
        tx.focus_when_shown_in("composer", "body", false);
    }
    tx.scroll_into_view_in("sidebar-lists", format!("channel-{}", id.0));
}

fn join(v: &mut PiluzViewState, id: ChannelId) {
    v.pending_actions.push(UiAction::SubscribeChannel(id));
    // Offline the model refuses, and nothing will come to wait for.
    if v.status.connection == ConnectionState::Connected {
        v.pending_join.insert(id);
    }
}

/// The buttons of a Channel: Join, or Mute and Leave.
fn actions<S: HasViewState>(p: &Palette, tr: Tr, ch: &BrowseChannelRow, joining: bool) -> El {
    let id = ch.id;
    let target = format!("#{}", ch.name);
    let buttons = row()
        .key("actions")
        .gap(6.0)
        .center_y()
        .shrink_by(0.0)
        .max_w_full()
        .flex_wrap();
    if !ch.subscribed {
        let shown = if joining {
            t!(tr, "channels.joining")
        } else {
            t!(tr, "channels.join")
        };
        return buttons.child(
            action_button(p, "join", shown, &name_for(shown, &target))
                .disabled(joining)
                .on_press(move |s: &mut S| join(s.view_state_mut(), id)),
        );
    }
    let (mute, leave) = if ch.muted {
        (t!(tr, "header.unmute"), t!(tr, "channels.leave"))
    } else {
        (t!(tr, "header.mute"), t!(tr, "channels.leave"))
    };
    let private = ch.invite_only;
    buttons
        .child(
            action_button(p, "toggle-mute", mute, &name_for(mute, &target)).on_press(
                push_action::<S>(UiAction::SetChannelMuted {
                    channel_id: id,
                    muted: !ch.muted,
                }),
            ),
        )
        .child(
            action_button(p, "leave", leave, &name_for(leave, &target)).on_press(
                move |s: &mut S, tx: &mut Tx| {
                    let v = s.view_state_mut();
                    if !private {
                        v.pending_actions.push(UiAction::UnsubscribeChannel(id));
                    } else if let Some(browser) = &mut v.channel_browser {
                        browser.confirm_leave = Some(id);
                        // A second press on Return must not confirm.
                        tx.focus_in(row_key(id), "cancel-leave", tx.focus_visible());
                    }
                },
            ),
        )
}

/// Asks before leaving a private Channel, which only its members can let the user back into.
fn confirm_leave<S: HasViewState>(p: &Palette, tr: Tr, ch: &BrowseChannelRow) -> El {
    let id = ch.id;
    let target = format!("#{}", ch.name);
    let question = t!(tr, "channels.confirm_leave", name = ch.name);
    let (confirm, cancel) = (t!(tr, "channels.confirm"), t!(tr, "message.cancel"));
    col()
        .key("confirm-leave")
        .role("alertdialog")
        .label(question.clone())
        .w_full()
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
            text(t!(tr, "channels.confirm_leave_body"))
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
                    action_button(p, "confirm", confirm, &name_for(confirm, &target)).on_press(
                        move |s: &mut S| {
                            let v = s.view_state_mut();
                            if let Some(browser) = &mut v.channel_browser {
                                browser.confirm_leave = None;
                            }
                            v.pending_actions.push(UiAction::UnsubscribeChannel(id));
                        },
                    ),
                )
                .child(
                    action_button(p, "cancel-leave", cancel, &name_for(cancel, &target)).on_press(
                        |s: &mut S, tx: &mut Tx| {
                            cancel_leave(s.view_state_mut(), tx);
                        },
                    ),
                ),
        )
}

/// A Channel's dot, name, and lock. For a joined one this is the button that shows it.
fn name_line<S: HasViewState>(p: &Palette, tr: Tr, ch: &BrowseChannelRow) -> El {
    let hashed = format!("#{}", ch.name);
    let private = t!(tr, "channels.private");
    let label = if ch.invite_only {
        format!("{hashed}, {private}")
    } else {
        hashed.clone()
    };
    let line = row()
        .key("open")
        .label(label)
        .w_full()
        .h(24.0)
        .gap(8.0)
        .center_y()
        .radius(6.0)
        .children(color_dot(ch.color.as_deref()))
        .child(
            text(hashed)
                .key("name")
                .font(BODY_STRONG)
                .color(p.text)
                .dir(Direction::Auto)
                .shrink()
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
        .children(ch.invite_only.then(|| {
            icon(&LOCK, 14.0)
                .key("private")
                .color(p.text_muted)
                .shrink_by(0.0)
                .a11y_hidden()
        }));
    if !ch.subscribed {
        return line.role("group");
    }
    let id = ch.id;
    line.role("button")
        .hover(p.raised)
        .on_press(move |s: &mut S, tx: &mut Tx| show_channel(s.view_state_mut(), id, tx))
}

fn channel_row<S: HasViewState>(v: &PiluzViewState, at: usize) -> El {
    let p = crate::theme::dark();
    let (Some(ch), Some(browser)) = (v.all_channels.get(at), &v.channel_browser) else {
        return el().h(0.0);
    };
    let tr = v.tr();
    let asking = browser.confirm_leave == Some(ch.id);
    let description = (!ch.description.is_empty()).then(|| {
        text(ch.description.clone())
            .key("description")
            .font(SMALL)
            .color(p.text_muted)
            .dir(Direction::Auto)
            .w_full()
            .truncate()
    });
    col()
        .key("row")
        .w_full()
        .py(6.0)
        .gap(6.0)
        .child(
            row()
                .key("line")
                .w_full()
                .flex_wrap()
                .gap(8.0)
                .center_y()
                .child(
                    col()
                        .key("about")
                        .grow(1.0)
                        // Narrower than this, the buttons take a line of their own.
                        .min_w(160.0)
                        .child(name_line::<S>(&p, tr, ch))
                        .children(description),
                )
                .child(actions::<S>(&p, tr, ch, v.pending_join.contains(&ch.id))),
        )
        .children(asking.then(|| confirm_leave::<S>(&p, tr, ch)))
}

fn list<S: HasViewState>(p: &Palette, v: &PiluzViewState, search: &str) -> El {
    let tr = v.tr();
    let found: Rc<[usize]> = matching(&v.all_channels, search).into();
    if found.is_empty() {
        let why = if v.all_channels.is_empty() {
            t!(tr, "sidebar.no_channels")
        } else {
            t!(tr, "channels.empty")
        };
        return text(why)
            .key("channel-browser-empty")
            .role("status")
            .font(BODY)
            .color(p.text_muted)
            .w_full()
            .wrap();
    }
    let keys = Rc::clone(&found);
    col()
        .key("channel-browser-list")
        .role("group")
        .label(t!(tr, "channels.list"))
        .w_full()
        .shrink()
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(
            col()
                .key("channel-rows")
                .w_full()
                .growth(GrowthSpec::default())
                .virtual_rows::<S>(
                    found.len(),
                    ESTIMATED_ROW,
                    move |s: &S, i| {
                        let at = keys.get(i).copied().unwrap_or(usize::MAX);
                        let row = s.view_state().all_channels.get(at);
                        row.map_or_else(String::new, |c| row_key(c.id)).into()
                    },
                    move |s: &S, i| {
                        let at = found.get(i).copied().unwrap_or(usize::MAX);
                        channel_row::<S>(s.view_state(), at)
                    },
                ),
        )
}

/// The open dialog over the window, or nothing.
pub(crate) fn channel_browser<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> Option<El> {
    let browser = v.channel_browser.as_ref()?;
    let tr = v.tr();
    let title = t!(tr, "sidebar.browse_channels");
    let close = |s: &mut S| s.view_state_mut().channel_browser = None;
    let search = text_input(&browser.search, BODY)
        .key(SEARCH)
        .single_line()
        .label(t!(tr, "channels.search"))
        .placeholder(t!(tr, "channels.search"), p.text_faint)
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
        .border(1.0, Color::TRANSPARENT)
        .focus_border(p.accent)
        .on_edit_opt(|s: &mut S| {
            s.view_state_mut()
                .channel_browser
                .as_mut()
                .map(|browser| &mut browser.search)
        })
        // The question about leaving a Channel is in its row, which the search may take away.
        .on_input_change(|s: &mut S, _tx: &mut Tx| {
            if let Some(browser) = &mut s.view_state_mut().channel_browser {
                browser.confirm_leave = None;
            }
        });
    Some(
        el().key("channel-browser-backdrop")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .px(16.0)
            .center()
            .fill(Color::BLACK.alpha(0.4))
            .child(
                col()
                    .key("channel-browser")
                    .role("dialog")
                    .label(title)
                    .modal(true, close)
                    // The window's handlers do not run behind a modal.
                    .key_layer(layer_key::<S>)
                    .w_full()
                    .max_w(500.0)
                    .max_h_frac(0.92)
                    .padding(20.0)
                    .gap(10.0)
                    .radius(10.0)
                    .fill(p.sidebar)
                    .border(1.0, p.hairline)
                    .child(dialog_header(
                        p,
                        title,
                        action_button(p, "channel-browser-close", "×", t!(tr, "channels.close"))
                            .on_press(close),
                    ))
                    .child(search)
                    // The same message as over the composer, which this dialog covers.
                    .children(write_error_banner::<S>(p, v).map(|banner| banner.shrink_by(0.0)))
                    .child(list::<S>(p, v, &browser.search.text)),
            ),
    )
}

/// The title of a dialog and the button that closes it.
pub(crate) fn dialog_header(p: &Palette, title: &'static str, close: El) -> El {
    row()
        .key("header")
        .w_full()
        .shrink_by(0.0)
        .gap(8.0)
        .center_y()
        .justify_between()
        .child(
            text(title)
                .key("title")
                .role("heading")
                .font(HEADING)
                .color(p.text)
                .min_w(0.0)
                .truncate(),
        )
        .child(close)
}
