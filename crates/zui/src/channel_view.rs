//! The view of a whole Channel: every Topic, the one with the newest message first, each with the
//! message that started it. Pressing a Topic opens it.

use std::borrow::Cow;

use rune::{Direction, El, GrowthSpec, LocalTime, ScrollSpec, Tx, VisibleRows, col, row, text};
use zmodel::{
    ActiveView, ChannelId, ConnectionState, ConversationKey, UiAction, dm_preview_snippet,
};

use crate::dm_inbox::format_compact_time;
use crate::i18n::{Tr, t};
use crate::pane_resize::compact_topic_divider;
use crate::shortcuts;
use crate::state::{
    ChannelTopicRow, HasViewState, MESSAGE_LIST, MessageRow, PiluzViewState, RowStart,
    display_topic,
};
use crate::theme::{BODY, BODY_STRONG, COMPACT_ROW_GAP, COMPACT_ROW_PAD, HEADING, Palette, SMALL};
use crate::view::{
    current_unix_secs, go_to_conversation, leave_for, message_row, unread_badge, with_unread,
};
use crate::virtual_views::pane_message;

/// Estimated height of a Topic with its first message, for rows not measured yet.
const ESTIMATED_TOPIC: f32 = 120.0;

/// The height of a row in the compact list.
pub(crate) const COMPACT_ROW: f32 = 36.0;

/// A longer first message is cut here, so that the next Topics stay in reach.
const MAX_START_HEIGHT: f32 = 240.0;

/// Where the cut fades out. Shorter messages have this much room under them, so they do not fade.
const CUT_FADE: f32 = 16.0;

/// How many Topics past the ones on screen have their first message fetched.
const LOOKAHEAD: usize = 3;

impl PiluzViewState {
    /// The Channel whose Topics the main pane lists.
    pub(crate) fn open_channel_view(&self) -> Option<ChannelId> {
        match self.active_view {
            Some(ActiveView::Channel(id)) => Some(id),
            _ => None,
        }
    }

    /// Whether the main pane is a browsable list of Topics or feed items that supports the
    /// compact (one-line) form: a Channel's Topic list or the Combined Feed.
    pub(crate) fn supports_compact_list(&self) -> bool {
        matches!(
            self.active_view,
            Some(ActiveView::Channel(_) | ActiveView::CombinedFeed)
        )
    }

    /// Whether the main pane lists rows one line each instead of drawing full messages.
    pub(crate) fn lists_compactly(&self) -> bool {
        self.shared.prefs.compact_topics && self.supports_compact_list()
    }

    /// The name of a Channel the user is subscribed to.
    pub(crate) fn channel_name(&self, id: ChannelId) -> Option<&str> {
        let channel = self.sidebar.channels.iter().find(|c| c.id == id)?;
        Some(&channel.name)
    }

    /// The Topics on screen and the next few, when some of them lack their first message. The host
    /// passes this to the model after each change and when [`HasViewState::on_topics_shown`] says
    /// that others came on screen.
    pub fn topic_starts_wanted(&self) -> Option<UiAction> {
        let channel_id = self.open_channel_view()?;
        if self.status.connection != ConnectionState::Connected {
            return None;
        }
        let shown = &self.visible_topics.as_ref()?.overlapping;
        let topics = &self.conversation.topics;
        let end = shown.end.saturating_add(LOOKAHEAD).min(topics.len());
        let shown = topics.get(shown.start..end)?;
        shown
            .iter()
            .any(|t| t.needs_start)
            .then(|| UiAction::LoadTopicStarts {
                channel_id,
                topics: shown.iter().map(|t| t.topic.clone()).collect(),
            })
    }
}

/// The list's key for a Topic. It stays when the first message arrives or changes.
pub(crate) fn topic_key(topic: &str) -> String {
    format!("topic-{}", topic.to_lowercase())
}

fn topic_list_key<S: HasViewState>(s: &S, i: usize) -> Cow<'_, str> {
    let topic = s.view_state().conversation.topics.get(i);
    Cow::Owned(topic.map_or_else(|| format!("gone-{i}"), |t| topic_key(&t.topic)))
}

/// Opens a Topic and clears focus so single-key shortcuts work right away. The press removes the
/// Topic's row, and otherwise focus would move on to the search field.
fn open_topic<S: HasViewState>(key: ConversationKey) -> impl Fn(&mut S, &mut Tx) + 'static {
    move |s: &mut S, tx: &mut Tx| {
        go_to_conversation(s.view_state_mut(), key.clone());
        tx.blur();
    }
}

/// The subscribed Channel that owns the open Topic, along with its name and Topic name.
pub(crate) fn parent_channel(v: &PiluzViewState) -> Option<(ChannelId, &str, &str)> {
    let ConversationKey::ChannelTopic { channel_id, topic } = v.conversation.key.as_ref()? else {
        return None;
    };
    let name = v.channel_name(*channel_id)?;
    Some((*channel_id, name, topic.as_str()))
}

/// The Topic's name, which opens it.
fn topic_header<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    t: &ChannelTopicRow,
    key: ConversationKey,
) -> El {
    let name = display_topic(v.tr(), &t.topic);
    row()
        .key("open-topic")
        .role("button")
        .label(with_unread(v.tr(), name, t.unread))
        .w_full()
        .h(28.0)
        .px(20.0)
        .gap(8.0)
        .center_y()
        .hover(p.raised)
        .on_press(open_topic::<S>(key))
        .child(
            text(name.to_owned())
                .key("name")
                .font(HEADING)
                .color(if t.muted { p.text_faint } else { p.accent })
                .dir(Direction::Auto)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
        .children(unread_badge(p, t.unread))
}

/// What stands where a Topic's first message is not there to show.
fn start_note(v: &PiluzViewState, start: RowStart) -> &'static str {
    let tr = v.tr();
    match start {
        RowStart::Empty => t!(tr, "feed.no_messages"),
        RowStart::Failed => t!(tr, "feed.empty"),
        _ if v.status.connection == ConnectionState::Connected => t!(tr, "feed.loading"),
        _ => t!(tr, "feed.empty"),
    }
}

fn topic_row<S: HasViewState>(
    v: &PiluzViewState,
    p: Palette,
    id: ChannelId,
    i: usize,
    now: LocalTime,
    touch: bool,
) -> El {
    let Some(t) = v.conversation.topics.get(i) else {
        return col().h(0.0);
    };
    let note = |shown: &'static str| {
        text(shown)
            .key("start-note")
            .font(SMALL)
            .color(p.text_faint)
            .px(20.0)
            .py(6.0)
    };
    let message = match t.start {
        RowStart::Message(at) => v.conversation.messages.get(at),
        _ => None,
    };
    let start = match (message, t.start) {
        (Some(m), _) => message_row::<S>(&p, v, m, now, touch),
        (None, start) => note(start_note(v, start)),
    };
    let key = ConversationKey::channel_topic(id, t.topic.clone());
    col()
        .key(topic_key(&t.topic))
        .w_full()
        .pt(4.0)
        .pb(4.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], p.hairline)
        .on_background_press(open_topic::<S>(key.clone()))
        .child(topic_header::<S>(&p, v, t, key))
        .child(start)
}

/// Fields shared by one-line rows in the compact Channel and Combined Feed views.
pub(crate) struct CompactRow<'a> {
    pub(crate) key: String,
    pub(crate) label: String,
    pub(crate) name: &'a str,
    pub(crate) name_width: f32,
    pub(crate) strong: bool,
    pub(crate) muted: bool,
    pub(crate) preview: String,
    pub(crate) time: Option<String>,
    pub(crate) unread: usize,
    pub(crate) selected: bool,
}

pub(crate) fn compact_list_version(
    v: &PiluzViewState,
    is_dark: bool,
    one_line: bool,
    name_width: f32,
) -> u64 {
    v.messages_version
        ^ v.theme_version(is_dark)
        ^ (u64::from(one_line) << 63)
        ^ if one_line {
            u64::from(name_width.round() as u16) << 32
        } else {
            0
        }
}

pub(crate) fn message_preview(tr: Tr, m: &MessageRow) -> String {
    let body = m.body.preview_text(t!(tr, "doc.spoiler"));
    format!("{}: {}", m.sender, dm_preview_snippet(&body))
}

pub(crate) fn compact_label(
    tr: Tr,
    name: &str,
    unread: usize,
    preview: &str,
    time: Option<&str>,
) -> String {
    let mut label = with_unread(tr, name, unread);
    for part in [Some(preview), time].into_iter().flatten() {
        label.push_str(", ");
        label.push_str(part);
    }
    label
}

pub(crate) fn compact_row<S: HasViewState>(
    p: &Palette,
    item: CompactRow<'_>,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    row()
        .key(item.key)
        .role("button")
        .help(item.label.clone())
        .label(item.label)
        .checked(item.selected)
        .w_full()
        .h(COMPACT_ROW)
        .px(COMPACT_ROW_PAD)
        .gap(COMPACT_ROW_GAP)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], p.hairline)
        .fill(if item.selected {
            p.raised
        } else {
            p.row_content
        })
        .hover(p.raised)
        .on_press(on_press)
        .child(
            text(item.name.to_owned())
                .key("name")
                .font(if item.strong { BODY_STRONG } else { BODY })
                .color(if item.muted { p.text_faint } else { p.text })
                .dir(Direction::Auto)
                .w(item.name_width)
                .shrink()
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
        .child(
            text(item.preview)
                .key("preview")
                .font(SMALL)
                .color(p.text_muted)
                .dir(Direction::Auto)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
        .children(item.time.map(|time| {
            text(time)
                .key("time")
                .font(SMALL)
                .color(p.text_faint)
                .shrink_by(0.0)
                .a11y_hidden()
        }))
        .children(unread_badge(p, item.unread))
}

/// A message on one line in the compact Combined Feed: its Conversation, who sent it, how it
/// begins, and when.
pub(crate) fn compact_message_row<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    m: &MessageRow,
    now_secs: i64,
    name_width: f32,
) -> El {
    let tr = v.tr();
    let selected = v
        .selected_message_index
        .and_then(|i| v.conversation.messages.get(i))
        .is_some_and(|s| s.id == m.id && s.origin == m.origin);
    let preview = message_preview(tr, m);
    let time = format_compact_time(tr, m.timestamp, now_secs, v.timestamp_tz);
    let name = m.conversation_label.as_str();
    let label = compact_label(tr, name, usize::from(m.unread), &preview, Some(&time));
    let open = m.open_action();
    compact_row::<S>(
        p,
        CompactRow {
            key: format!("msg-{}", m.id.0),
            label,
            name,
            name_width,
            strong: m.unread,
            muted: false,
            preview,
            time: Some(time),
            unread: 0,
            selected,
        },
        move |s: &mut S, tx: &mut Tx| {
            leave_for(s.view_state_mut(), open.clone());
            tx.blur();
        },
    )
}

/// A Topic on one line: its name, who started it, how the first message begins, and when.
fn compact_topic_row<S: HasViewState>(
    v: &PiluzViewState,
    p: Palette,
    id: ChannelId,
    i: usize,
    now_secs: i64,
    name_width: f32,
) -> El {
    let Some(t) = v.conversation.topics.get(i) else {
        return col().h(0.0);
    };
    let tr = v.tr();
    let at = match t.start {
        RowStart::Message(at) => Some(at),
        _ => None,
    };
    let message = at.and_then(|at| v.conversation.messages.get(at));
    let selected = at.is_some() && v.selected_message_index == at;
    let preview = match message {
        Some(m) => message_preview(tr, m),
        None => start_note(v, t.start).to_owned(),
    };
    let time = message.map(|m| format_compact_time(tr, m.timestamp, now_secs, v.timestamp_tz));
    let name = display_topic(tr, &t.topic);
    let label = compact_label(tr, name, t.unread, &preview, time.as_deref());
    compact_row::<S>(
        &p,
        CompactRow {
            key: topic_key(&t.topic),
            label,
            name,
            name_width,
            strong: t.unread > 0,
            muted: t.muted,
            preview,
            time,
            unread: t.unread,
            selected,
        },
        open_topic::<S>(ConversationKey::channel_topic(id, t.topic.clone())),
    )
}

/// Cuts the text of a long first message.
pub(crate) fn cut_start(body: El) -> El {
    col()
        .key("start")
        .w_full()
        .max_h(MAX_START_HEIGHT)
        .clip_fade(0.0, 0.0, 0.0, CUT_FADE)
        .child(body.shrink_by(0.0))
        .child(
            row()
                .key("room")
                .w_full()
                .h(CUT_FADE)
                .shrink_by(0.0)
                .a11y_hidden(),
        )
}

/// Notes which Topics are on screen. This is bookkeeping that the view does not draw.
fn note_visible_topics<S: HasViewState>(s: &mut S, rows: VisibleRows) -> bool {
    let v = s.view_state_mut();
    let media_needed = v.note_visible_topics(rows);
    let wanted = v.topic_starts_wanted().is_some();
    if media_needed {
        s.on_media_needed();
    }
    if wanted {
        s.on_topics_shown();
    }
    false
}

/// The Topics of Channel `id`, or why there are none to list.
pub(crate) fn channel_view<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    id: ChannelId,
    main_width: f32,
    now: LocalTime,
    touch: bool,
) -> El {
    let tr = v.tr();
    if v.conversation.topics.is_empty() {
        let (key, title, body) = if v.channel_name(id).is_none() {
            (
                "channel-not-joined",
                t!(tr, "channel.not_joined"),
                t!(tr, "channel.not_joined_body"),
            )
        } else if v.conversation.topics_known {
            (
                "channel-empty",
                t!(tr, "channel.no_topics"),
                t!(tr, "channel.no_topics_body"),
            )
        } else if v.sidebar.topics_failed {
            (
                "channel-failed",
                t!(tr, "fetch.topics_failed"),
                t!(tr, "feed.empty"),
            )
        } else {
            return text(t!(tr, "feed.loading"))
                .key("channel-loading")
                .role("status")
                .font(SMALL)
                .color(p.text_muted)
                .grow(1.0)
                .padding(20.0);
        };
        return pane_message(p, key, title, body);
    }
    let palette = *p;
    let one_line = v.shared.prefs.compact_topics;
    let name_width = v.compact_topic_name_width_in(main_width);
    // Rows are drawn again in the other form. The list keeps its key, and so its place.
    let version = compact_list_version(v, palette.is_dark, one_line, name_width);
    let now_secs = v.timestamp_now_secs.unwrap_or_else(current_unix_secs);
    let list = col()
        .key(MESSAGE_LIST)
        .role("feed")
        .label(t!(tr, "channel.topics"))
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .child(
            col()
                .key("topic-rows")
                .w_full()
                .growth(GrowthSpec::default())
                .virtual_rows::<S>(
                    v.conversation.topics.len(),
                    if one_line {
                        COMPACT_ROW
                    } else {
                        ESTIMATED_TOPIC
                    },
                    topic_list_key::<S>,
                    move |s: &S, i| {
                        if one_line {
                            compact_topic_row::<S>(
                                s.view_state(),
                                palette,
                                id,
                                i,
                                now_secs,
                                name_width,
                            )
                        } else {
                            topic_row::<S>(s.view_state(), palette, id, i, now, touch)
                        }
                    },
                )
                .virtual_rows_version(version)
                .on_visible_rows_detail::<S>(note_visible_topics::<S>),
        );
    let divider = one_line
        .then(|| {
            compact_topic_divider::<S>(
                p,
                v,
                main_width,
                v.conversation.topics.len() as f32 * COMPACT_ROW,
            )
        })
        .flatten();
    // Each view has its own scroll offset, as in the message list.
    col()
        .key(format!("list-{}", v.list_epoch))
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .child(list)
        .children(divider)
}

/// Goes back from a Topic to its Channel `id`. As in [`topic_header`], the button goes away.
pub(crate) fn back_to_channel<S: HasViewState>(
    id: ChannelId,
) -> impl Fn(&mut S, &mut Tx) + 'static {
    move |s: &mut S, tx: &mut Tx| {
        shortcuts::open_view(s.view_state_mut(), ActiveView::Channel(id));
        tx.blur();
    }
}

/// Opens the view of Channel `id`.
pub(crate) fn open_channel<S: HasViewState>(id: ChannelId) -> impl Fn(&mut S) + 'static {
    move |s: &mut S| {
        shortcuts::open_view(s.view_state_mut(), ActiveView::Channel(id));
    }
}
