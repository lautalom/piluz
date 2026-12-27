//! The sidebar's Channels section: the filter, each Channel with its newest Topics, the muted
//! Channels folded at the end, and the way into the "Browse channels" dialog.

use rune::{
    Align, Color, Direction, El, Icon, Key, KeyEvent, Side, TextEdit, Tx, col, el, icon, row, text,
    text_input,
};
use zmodel::{ChannelId, ConversationKey, UiAction};

use crate::channel_browser;
use crate::composer::{self, action_button};
use crate::fold::SearchQuery;
use crate::i18n::{Tr, t};
use crate::icons::{CHEVRON_DOWN, DOTS};
use crate::menu::{focus_step, menu_item, menu_step};
use crate::org_switcher::toggle_org_switcher;
use crate::shortcuts::{account_chord, is_switcher_chord, select_account};
use crate::state::{
    ChannelRow, HasViewState, PiluzViewState, SIDEBAR_TOPIC_PREVIEW, TopicRow, display_topic,
};
use crate::theme::{BODY, Palette, SMALL};
use crate::view::{
    empty_label, name_for, open_conversation, parse_hex_color, section_label, skeleton_rows,
    unread_badge, with_unread,
};

/// Keys of the rows of a Channel's menu.
const NEW_TOPIC: &str = "new-topic";
const MARK_READ: &str = "mark-read";
const MUTE: &str = "toggle-channel-mute";

/// Key of the field that filters the Channels.
pub(crate) const CHANNEL_FILTER: &str = "sidebar-channel-filter";

static CHEVRON_RIGHT: Icon = Icon {
    name: "piluz-chevron-right",
    view: 16.0,
    body: r#"<path d="M6.25 4.5L9.75 8L6.25 11.5" stroke="currentColor" stroke-width="1.5" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

static CHEVRON_LEFT: Icon = Icon {
    name: "piluz-chevron-left",
    view: 16.0,
    body: r#"<path d="M9.75 4.5L6.25 8L9.75 11.5" stroke="currentColor" stroke-width="1.5" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// The row under a Channel's Topics that lists more or fewer of them.
#[derive(Clone, Copy, PartialEq, Eq)]
enum More {
    Show,
    Hide,
}

/// A Channel as the sidebar draws it now.
struct Shown<'a> {
    channel: &'a ChannelRow,
    /// The Topics listed, by index into the Channel's.
    topics: Vec<usize>,
    /// How many Topics there are to list: those the filter finds, or else all.
    count: usize,
    more: Option<More>,
    /// The user has the Channel expanded. The filter lists the Topics it finds either way.
    expanded: bool,
}

fn contains(text: &str, query: &str) -> Option<()> {
    text.contains(query).then_some(())
}

impl PiluzViewState {
    /// What the filter over the Channels looks for, if anything. A `#` before a Channel's name is
    /// how it is drawn, not part of it.
    fn channel_filter_query(&self) -> Option<SearchQuery> {
        let text = self.sidebar_channel_filter.text.trim();
        let text = text.trim_start_matches('#').trim_start();
        (!text.is_empty()).then(|| SearchQuery::new(text))
    }

    fn lists_all_topics(&self, channel: ChannelId) -> bool {
        self.active_account()
            .and_then(|account| self.expanded_all_topics.get(account))
            .is_some_and(|channels| channels.contains(&channel))
    }

    /// Lists all Topics of `channel` in the sidebar, or the newest [`SIDEBAR_TOPIC_PREVIEW`].
    fn list_all_topics(&mut self, channel: ChannelId, all: bool) {
        let Some(account) = self.active_account().cloned() else {
            return;
        };
        let channels = self.expanded_all_topics.entry(account).or_default();
        if all {
            channels.insert(channel);
        } else {
            channels.remove(&channel);
        }
    }

    fn unfold_muted_channels(&mut self, unfold: bool) {
        if let Some(account) = self.active_account().cloned() {
            self.muted_channels_expanded.insert(account, unfold);
        }
    }

    /// Whether muting `channel` moves it into the folded muted section, out of sight.
    fn folds_when_muted(&self, channel: ChannelId) -> bool {
        let unfolded = self
            .active_account()
            .and_then(|account| self.muted_channels_expanded.get(account))
            .is_some_and(|unfolded| *unfolded);
        // An open muted Channel holds the section open.
        let held = matches!(
            &self.conversation.key,
            Some(ConversationKey::ChannelTopic { channel_id, .. })
                if *channel_id == channel
                    || self.sidebar.channels.iter().any(|c| c.muted && c.id == *channel_id)
        );
        !unfolded && !held && self.channel_filter_query().is_none()
    }

    /// Expands `channel` and shows it, whatever the filter or the fold of the muted Channels hid.
    /// Returns its newest Topic.
    pub(crate) fn reveal_channel(&mut self, channel: ChannelId) -> Option<ConversationKey> {
        self.sidebar_channel_filter.replace_text(String::new());
        if let Some(account) = self.active_account().cloned()
            && self.is_channel_collapsed(&account, channel)
        {
            self.toggle_channel(channel);
        }
        let row = self.sidebar.channels.iter().find(|c| c.id == channel)?;
        let newest = row.topics.first().map(|t| t.name.clone());
        if row.muted {
            self.unfold_muted_channels(true);
        }
        newest.map(|topic| ConversationKey::channel_topic(channel, topic))
    }

    /// `channel` as the sidebar draws it, or `None` when the filter finds neither its name nor one
    /// of its Topics. The filter reads every Topic of the row, listed before or not.
    fn shown_channel<'a>(
        &self,
        channel: &'a ChannelRow,
        filter: Option<&SearchQuery>,
    ) -> Option<Shown<'a>> {
        // Read the UI-local set, not `channel.expanded`: a header click changes the set at once,
        // while the projected row only catches up on the next `sync_from_app_state`.
        let expanded = !self
            .active_account()
            .is_some_and(|a| self.is_channel_collapsed(a, channel.id));
        let all = 0..channel.topics.len();
        let mut topics: Vec<usize> = Vec::new();
        if let Some(query) = filter {
            let tr = self.tr();
            let found = |t: &TopicRow| query.rank(display_topic(tr, &t.name), contains).is_some();
            topics.extend(all.clone().filter(|&i| found(&channel.topics[i])));
            if topics.is_empty() && query.rank(&channel.name, contains).is_none() {
                return None;
            }
        }
        if topics.is_empty() && expanded {
            topics.extend(all);
        }
        let count = topics.len();
        let lists_all = self.lists_all_topics(channel.id);
        if !lists_all {
            let mut before = 0;
            topics.retain(|&i| {
                before += 1;
                before <= SIDEBAR_TOPIC_PREVIEW || channel.topics[i].active
            });
        }
        let more = if count <= SIDEBAR_TOPIC_PREVIEW {
            None
        } else if topics.len() < count {
            Some(More::Show)
        } else if lists_all {
            Some(More::Hide)
        } else {
            None
        };
        Some(Shown {
            channel,
            topics,
            count,
            more,
            expanded,
        })
    }
}

/// Empties the filter, or takes focus out of it when it is empty already. Returns false when
/// Escape means something else: the filter is empty and unfocused, or another field has focus.
pub(crate) fn escape_channel_filter(v: &mut PiluzViewState, tx: &mut Tx) -> bool {
    let focused = tx.focus_within(CHANNEL_FILTER);
    if !v.sidebar_open.unwrap_or(!v.narrow_window) || (tx.text_focused() && !focused) {
        return false;
    }
    if !v.sidebar_channel_filter.text.is_empty() {
        v.sidebar_channel_filter.replace_text(String::new());
        return true;
    }
    if focused {
        tx.blur();
    }
    focused
}

/// A row of a Channel that is not a Topic, in line with the Topics.
fn small_row(p: &Palette, key: &'static str, shown: &str, label: String) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .h(24.0)
        .pl(36.0)
        .pr(12.0)
        .center_y()
        .hover(p.raised)
        .child(
            text(shown.to_owned())
                .key("text")
                .font(SMALL)
                .color(p.text_faint)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
}

fn topic_row<S: HasViewState>(p: &Palette, tr: Tr, id: ChannelId, i: usize, t: &TopicRow) -> El {
    let key = ConversationKey::channel_topic(id, t.name.clone());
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
}

/// Lists all `count` Topics of a Channel, or of those the filter finds, or only the newest again.
/// The button that takes this one's place gets its focus.
fn more_row<S: HasViewState>(p: &Palette, tr: Tr, ch: &ChannelRow, count: usize, more: More) -> El {
    let id = ch.id;
    let (key, other, shown) = match more {
        More::Show => (
            "show-all-topics",
            "show-fewer-topics",
            t!(tr, "sidebar.show_all_topics", count = count),
        ),
        More::Hide => (
            "show-fewer-topics",
            "show-all-topics",
            t!(tr, "sidebar.show_fewer_topics").to_owned(),
        ),
    };
    let label = name_for(&shown, &format!("#{}", ch.name));
    small_row(p, key, &shown, label).on_press(move |s: &mut S, tx: &mut Tx| {
        s.view_state_mut().list_all_topics(id, more == More::Show);
        tx.focus_in(format!("channel-{}", id.0), other, tx.focus_visible());
    })
}

/// A Channel with its header and its Topics. What can be done with it is in a menu that the
/// header's button opens, shown while the pointer or keyboard focus is on the header.
fn channel_row<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    shown: &Shown<'_>,
    touch: bool,
) -> El {
    let tr = v.tr();
    let ch = shown.channel;
    let id = ch.id;
    let hashed = format!("#{}", ch.name);
    let topics = shown
        .topics
        .iter()
        .filter_map(|&i| Some(topic_row::<S>(p, tr, id, i, ch.topics.get(i)?)));
    let more = shown
        .more
        .map(|more| more_row::<S>(p, tr, ch, shown.count, more));
    let open = v.channel_menu == Some(id);
    let actions_label = t!(tr, "sidebar.channel_actions");
    // Each Channel's button has its own key, which the menu anchors to.
    let actions = el()
        .key(actions_key(id))
        .role("button")
        .label(name_for(actions_label, &hashed))
        .help(actions_label)
        .expanded(open)
        .size(24.0, 24.0)
        .shrink_by(0.0)
        .radius(6.0)
        .center()
        .hover(p.hairline)
        .group_opacity(if open || touch { 1.0 } else { 0.0 }, 1.0)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            let v = s.view_state_mut();
            v.emoji_picker = None;
            v.channel_menu = Some(id);
            tx.focus_when_shown(NEW_TOPIC, tx.focus_visible());
        })
        .child(
            icon(&DOTS, 16.0)
                .key("icon")
                .color(p.text_muted)
                .a11y_hidden(),
        );
    // The expand toggle and the menu button sit side by side in a plain row: a button inside
    // another button is not reachable on its own by assistive technology.
    let toggle = row()
        .key("toggle")
        .role("button")
        .label(with_unread(tr, &hashed, ch.unread))
        .expanded(shown.expanded || !shown.topics.is_empty())
        .h_full()
        .grow(1.0)
        .min_w(0.0)
        .pl(16.0)
        .gap(8.0)
        .center_y()
        .on_press(move |s: &mut S| s.view_state_mut().toggle_channel(id))
        .children(color_dot(ch.color.as_deref()))
        .child(
            text(hashed)
                .key("name")
                .font(BODY)
                .color(if ch.muted { p.text_faint } else { p.text })
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        );
    col()
        .key(format!("channel-{}", id.0))
        .child(
            row()
                .key("header")
                .w_full()
                .h(28.0)
                .pr(12.0)
                .gap(4.0)
                .center_y()
                .hover(p.raised)
                .hover_group()
                .child(toggle)
                .child(actions)
                // Last, so it lines up with the Topics' counts.
                .children(unread_badge(p, ch.unread)),
        )
        .children(topics)
        .children(more)
}

/// Key of the button that opens a Channel's menu.
fn actions_key(id: ChannelId) -> String {
    format!("channel-actions-{}", id.0)
}

/// Closes a Channel's menu and hands focus back to the button that opened it.
fn close_channel_menu(v: &mut PiluzViewState, tx: &mut Tx) {
    if let Some(id) = v.channel_menu.take() {
        tx.focus_in(
            format!("channel-{}", id.0),
            actions_key(id),
            tx.focus_visible(),
        );
    }
}

fn channel_menu_key<S: HasViewState>(s: &mut S, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let v = s.view_state_mut();
    if let Some(index) = account_chord(ev) {
        return select_account(v, index);
    }
    if is_switcher_chord(ev) {
        toggle_org_switcher(v, tx, true);
        return true;
    }
    if ev.key == Key::Escape {
        close_channel_menu(v, tx);
        return true;
    }
    let Some(delta) = menu_step(ev) else {
        return false;
    };
    let unread = v
        .sidebar
        .channels
        .iter()
        .any(|c| Some(c.id) == v.channel_menu && c.unread > 0);
    let keys: Vec<String> = [Some(NEW_TOPIC), unread.then_some(MARK_READ), Some(MUTE)]
        .into_iter()
        .flatten()
        .map(str::to_owned)
        .collect();
    focus_step(tx, &keys, delta);
    true
}

fn channel_menu_item(p: &Palette, key: &'static str, shown: &str, hashed: &str) -> El {
    menu_item(p, key).label(name_for(shown, hashed)).child(
        text(shown.to_owned())
            .key("text")
            .font(BODY)
            .color(p.text)
            .grow(1.0)
            .min_w(0.0)
            .truncate()
            .a11y_hidden(),
    )
}

/// The open Channel menu, under that Channel's button.
pub(crate) fn channel_menu<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> Option<El> {
    let id = v.channel_menu?;
    let ch = v.sidebar.channels.iter().find(|c| c.id == id)?;
    let tr = v.tr();
    let hashed = format!("#{}", ch.name);
    let name = ch.name.clone();
    let new_topic = channel_menu_item(p, NEW_TOPIC, t!(tr, "sidebar.new_topic"), &hashed)
        .autofocus()
        .on_press(move |s: &mut S, tx: &mut Tx| {
            let v = s.view_state_mut();
            v.channel_menu = None;
            v.enter_new_topic(id, name.clone());
            tx.focus_when_shown("topic-name", true);
        });
    let mark_read = (ch.unread > 0).then(|| {
        channel_menu_item(p, MARK_READ, t!(tr, "sidebar.mark_read"), &hashed).on_press(
            move |s: &mut S, tx: &mut Tx| {
                let v = s.view_state_mut();
                close_channel_menu(v, tx);
                v.pending_actions.push(UiAction::MarkChannelRead(id));
            },
        )
    });
    let muted = ch.muted;
    let shown = if muted {
        t!(tr, "sidebar.unmute_channel")
    } else {
        t!(tr, "sidebar.mute_channel")
    };
    let mute =
        channel_menu_item(p, MUTE, shown, &hashed).on_press(move |s: &mut S, tx: &mut Tx| {
            let v = s.view_state_mut();
            if !muted && v.folds_when_muted(id) {
                v.channel_menu = None;
                tx.focus_when_shown("muted-channels-toggle", tx.focus_visible());
            } else {
                close_channel_menu(v, tx);
            }
            v.pending_actions.push(UiAction::SetChannelMuted {
                channel_id: id,
                muted: !muted,
            });
        });
    Some(
        col()
            .key("channel-menu")
            .role("menu")
            .label(name_for(t!(tr, "sidebar.channel_actions"), &hashed))
            .modal_tx(true, |s: &mut S, tx: &mut Tx| {
                close_channel_menu(s.view_state_mut(), tx);
            })
            // The window's handlers do not run behind a modal.
            .key_layer(channel_menu_key::<S>)
            .w(200.0)
            .padding(6.0)
            .gap(2.0)
            .radius(8.0)
            .fill(p.sidebar)
            .border(1.0, p.hairline)
            .child(new_topic)
            .children(mark_read)
            .child(mute)
            .anchored_fit(actions_key(id), Side::Bottom, Align::Start, 4.0),
    )
}

/// A dot in a Channel's colour, if it has one that can be drawn.
pub(crate) fn color_dot(color: Option<&str>) -> Option<El> {
    let color = parse_hex_color(color?)?;
    Some(
        el().key("color")
            .size(8.0, 8.0)
            .radius(4.0)
            .shrink_by(0.0)
            .fill(color)
            .a11y_hidden(),
    )
}

fn filter_text<S: HasViewState>(s: &mut S) -> &mut TextEdit {
    &mut s.view_state_mut().sidebar_channel_filter
}

fn filter_field<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let label = t!(tr, "sidebar.filter");
    let clear = (!v.sidebar_channel_filter.text.is_empty()).then(|| {
        action_button(
            p,
            "sidebar-channel-filter-clear",
            "×",
            t!(tr, "sidebar.filter_clear"),
        )
        .on_press(|s: &mut S, tx: &mut Tx| {
            filter_text(s).replace_text(String::new());
            tx.focus(CHANNEL_FILTER, false);
        })
    });
    row()
        .key("channel-filter")
        .role("search")
        .label(label)
        .w_full()
        .px(12.0)
        .pt(2.0)
        .pb(6.0)
        .gap(6.0)
        .center_y()
        .child(
            text_input(&v.sidebar_channel_filter, SMALL)
                .key(CHANNEL_FILTER)
                .single_line()
                .label(label)
                .placeholder(label, p.text_faint)
                .dir(Direction::Auto)
                .color(p.text)
                .grow(1.0)
                .min_w(0.0)
                .h(28.0)
                .px(10.0)
                .align_y(Align::Center)
                .radius(14.0)
                .fill(p.window)
                .border(1.0, Color::TRANSPARENT)
                .focus_border(p.accent)
                .on_edit(filter_text::<S>),
        )
        .children(clear)
}

/// Folds or unfolds the muted Channels under it. While they are `held` open a press does nothing: it
/// would show no change and still fold them later.
fn muted_toggle<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    count: usize,
    unfolded: bool,
    held: bool,
) -> El {
    let shown = t!(v.tr(), "sidebar.muted_channels", count = count);
    let chevron = if unfolded {
        &CHEVRON_DOWN
    } else if v.is_rtl() {
        &CHEVRON_LEFT
    } else {
        &CHEVRON_RIGHT
    };
    row()
        .key("muted-channels-toggle")
        .role("button")
        .label(shown.clone())
        .expanded(unfolded)
        .w_full()
        .h(28.0)
        .px(12.0)
        .gap(6.0)
        .center_y()
        .hover(p.raised)
        .on_press(move |s: &mut S| {
            if !held {
                s.view_state_mut().unfold_muted_channels(!unfolded);
            }
        })
        .child(
            icon(chevron, 14.0)
                .key("chevron")
                .color(p.text_faint)
                .shrink_by(0.0)
                .a11y_hidden(),
        )
        .child(
            text(shown)
                .key("text")
                .font(SMALL)
                .color(p.text_muted)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
}

/// The Channels label and everything under it.
pub(crate) fn channels_section<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    touch: bool,
) -> Vec<El> {
    let tr = v.tr();
    let mut out = vec![section_label(
        p,
        "channels-label",
        t!(tr, "sidebar.channels"),
    )];
    let channels = &v.sidebar.channels;
    // Skeleton bars only stand in before any Organization exists; a connected Organization with
    // nothing to list says so.
    if !v.status.has_accounts {
        out.extend(skeleton_rows(
            p,
            "channel-skeleton",
            &[120.0, 92.0, 140.0, 76.0, 108.0],
        ));
        return out;
    }
    if !channels.is_empty() {
        out.push(filter_field::<S>(p, v));
    }
    out.extend(
        composer::topics_error_banner::<S>(p, v)
            .map(|banner| col().key("topics-error-row").px(12.0).pb(6.0).child(banner)),
    );
    let filter = v.channel_filter_query();
    let (muted, listed): (Vec<_>, Vec<_>) = channels
        .iter()
        .filter_map(|c| v.shown_channel(c, filter.as_ref()))
        .partition(|shown| shown.channel.muted);
    if channels.is_empty() {
        out.push(empty_label(
            p,
            "channels-empty",
            t!(tr, "sidebar.no_channels"),
        ));
    } else if muted.is_empty() && listed.is_empty() {
        out.push(
            empty_label(p, "channels-no-matches", t!(tr, "sidebar.filter_empty"))
                .role("status")
                .wrap(),
        );
    }
    out.extend(
        listed
            .iter()
            .map(|shown| channel_row::<S>(p, v, shown, touch)),
    );
    if !muted.is_empty() {
        let open = v.conversation.key.as_ref();
        let has_open = |shown: &Shown<'_>| matches!(open, Some(ConversationKey::ChannelTopic { channel_id, .. }) if *channel_id == shown.channel.id);
        let held = filter.is_some() || muted.iter().any(has_open);
        let unfolded = held
            || v.active_account()
                .and_then(|account| v.muted_channels_expanded.get(account))
                .is_some_and(|unfolded| *unfolded);
        out.push(muted_toggle::<S>(p, v, muted.len(), unfolded, held));
        if unfolded {
            out.extend(
                muted
                    .iter()
                    .map(|shown| channel_row::<S>(p, v, shown, touch)),
            );
        }
    }
    out.push(channel_browser::browse_button::<S>(p, tr));
    out
}
