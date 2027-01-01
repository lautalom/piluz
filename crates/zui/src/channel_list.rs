//! The sidebar's Channels section: the filter over all Channels, each Channel with its newest Topics
//! and the filter over those, the muted Channels folded at the end, and the way into the "Browse
//! channels" dialog.

use rune::{
    Align, Color, El, Icon, Key, KeyEvent, ScrollSpec, Side, TextEdit, Tx, col, el, icon, row, text,
};
use zmodel::{
    ChannelId, ChannelIndicatorStyle, ChannelMarker, ConversationKey, UiAction, normalize_hex_color,
};

use crate::channel_browser;
use crate::channel_filter::{self, ChannelFilter};
use crate::channel_view::open_channel;
use crate::composer::{self, action_button, small_button};
use crate::fold::SearchQuery;
use crate::i18n::{Tr, t};
use crate::icons::{
    AUTO, CHECK, CHEVRON_DOWN, COLLAPSE_ALL, DIAMOND, DOTS, EXPAND_ALL, HASH, NO_MARKER, SEARCH,
};
use crate::menu::{focus_step, menu_step, menu_text_item};
use crate::overlay::{ActiveOverlay, ChannelCustomizeState};
use crate::shortcuts::handle_global_chord;
use crate::state::{
    ChannelRow, ChannelTopicFilterState, HasViewState, PiluzViewState, SIDEBAR_FOLD_AT_END,
    SIDEBAR_TOPIC_CAP, SIDEBAR_TOPIC_PREVIEW, TopicRow, display_topic,
};
use crate::theme::{
    BODY, ChannelCard, Palette, SECTION, SMALL, contrast_ratio, legible_channel_color,
    sidebar_section_style,
};
use crate::view::{
    empty_label, name_for, open_conversation, parse_hex_color, single_line_input, skeleton_rows,
    unread_badge, unsent_mark, with_unread, with_unsent,
};

/// Keys of the rows of a Channel's menu.
const NEW_TOPIC: &str = "new-topic";
const FILTER_TOPICS: &str = "filter-topics";
const MARK_READ: &str = "mark-read";
const CUSTOMIZE: &str = "customize-channel";
const MUTE: &str = "toggle-channel-mute";

/// Standard Zulip Channel colors offered in the color picker.
pub(crate) const CHANNEL_COLOR_PALETTE: [&str; 24] = [
    "#76ce90", "#fae589", "#a6c7e5", "#e79ab5", "#bfd56f", "#f4ae55", "#b0a5fd", "#addfe5",
    "#f5ce6e", "#c2726a", "#94c849", "#bd86e5", "#ee7e4a", "#a6dcbf", "#95a5fd", "#53a063",
    "#9987e1", "#e4523d", "#c2c2c2", "#4f8de4", "#c6a8ad", "#e7cc4d", "#c8bebf", "#a47462",
];

struct EmojiCategory {
    label: fn(Tr) -> &'static str,
    emojis: &'static [&'static str],
}

const CHANNEL_EMOJI_CATEGORIES: [EmojiCategory; 5] = [
    EmojiCategory {
        label: |tr| t!(tr, "channel.customize_emoji_places"),
        emojis: &[
            "🏠", "🏢", "🏡", "🏫", "🏥", "🏦", "🏰", "🗼", "🌉", "🌍", "🏝️", "🏕️",
        ],
    },
    EmojiCategory {
        label: |tr| t!(tr, "channel.customize_emoji_faces"),
        emojis: &[
            "😀", "😎", "🤔", "🥳", "🤖", "👻", "🧠", "👀", "👋", "🙌", "🔥", "❤️",
        ],
    },
    EmojiCategory {
        label: |tr| t!(tr, "channel.customize_emoji_work"),
        emojis: &[
            "💻", "🛠️", "⚙️", "🐛", "🚀", "📦", "🧪", "📊", "📈", "📝", "📚", "🔒",
        ],
    },
    EmojiCategory {
        label: |tr| t!(tr, "channel.customize_emoji_objects"),
        emojis: &[
            "📣", "🔔", "🎯", "💡", "📌", "📎", "🗂️", "🗓️", "🎨", "🎵", "☕", "🏆",
        ],
    },
    EmojiCategory {
        label: |tr| t!(tr, "channel.customize_emoji_symbols"),
        emojis: &[
            "⭐", "✨", "⚡", "✅", "❓", "❗", "💬", "🔁", "🔗", "🏷️", "🧭", "🧩",
        ],
    },
];

/// Topics line up with the name of their Channel, after its chevron and colour.
const TOPIC_INDENT: f32 = 44.0;

/// Corner radius of a Channel's card.
const CARD_RADIUS: f32 = 8.0;

/// Key of the field that filters the Channels.
pub(crate) const CHANNEL_FILTER: &str = "sidebar-channel-filter";
/// Key of the button that shows and hides that field.
const TOGGLE_FILTER: &str = "toggle-channel-filter";
/// Key of the field that filters the Topics of one Channel.
pub(crate) const TOPIC_FILTER_INPUT: &str = "channel-topic-filter-input";

static CHEVRON_RIGHT: Icon = Icon {
    name: "piluz-chevron-right",
    view: 16.0,
    body: r#"<path d="M6.25 4.5L9.75 8L6.25 11.5" stroke="currentColor" stroke-width="1.5" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#,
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
    /// How many Topics there are to list: those a filter finds, or else all.
    count: usize,
    more: Option<More>,
    /// The user has the Channel expanded. The filter lists the Topics it finds either way.
    expanded: bool,
    /// The filter found the Channel only with typos.
    has_typos: bool,
    /// The filter over this Channel's Topics finds none.
    no_matching_topics: bool,
}

impl Shown<'_> {
    fn hides_unsent(&self) -> bool {
        let topics = self.channel.topics.iter().enumerate();
        topics
            .filter(|(_, topic)| topic.has_unsent)
            .any(|(i, _)| !self.topics.contains(&i))
    }
}

impl PiluzViewState {
    /// Whether the filter over the Channels looks for anything.
    fn filters_channels(&self) -> bool {
        channel_filter::trimmed(&self.sidebar_channel_filter.text).is_some()
    }

    /// Whether the field that filters the Channels is on screen.
    pub(crate) fn shows_channel_filter(&self) -> bool {
        self.sidebar_channel_filter_open || !self.sidebar_channel_filter.text.is_empty()
    }

    /// The Channel in the main pane, whole or with one of its Topics.
    fn shown_channel_id(&self) -> Option<ChannelId> {
        match &self.conversation.key {
            Some(ConversationKey::ChannelTopic { channel_id, .. }) => Some(*channel_id),
            _ => self.open_channel_view(),
        }
    }

    fn close_channel_filter(&mut self) {
        self.sidebar_channel_filter.replace_text(String::new());
        self.sidebar_channel_filter_open = false;
    }

    /// Whether the filter over the Topics of `channel` is open.
    fn filters_topics_of(&self, channel: ChannelId) -> bool {
        self.channel_topic_filter
            .as_ref()
            .is_some_and(|f| f.channel_id == channel)
    }

    /// Opens an empty filter over the Topics of Channel `id`, in place of any other filter.
    pub(crate) fn open_channel_topic_filter(&mut self, id: ChannelId, tx: &mut Tx) {
        self.close_channel_filter();
        if self.channel_menu().is_some() || self.channel_customize().is_some() {
            self.close_overlay();
        }
        self.emoji_picker = None;
        self.channel_topic_filter = Some(ChannelTopicFilterState {
            channel_id: id,
            query: TextEdit::default(),
        });
        tx.focus_when_shown(TOPIC_FILTER_INPUT, true);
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
        // A muted Channel that is open, or whose Topics are filtered, holds the section open.
        let holds = |id: ChannelId| {
            id == channel || self.sidebar.channels.iter().any(|c| c.muted && c.id == id)
        };
        let held = self.shown_channel_id().is_some_and(holds)
            || self
                .channel_topic_filter
                .as_ref()
                .is_some_and(|f| holds(f.channel_id));
        !unfolded && !held && !self.filters_channels()
    }

    /// Expands `channel` and shows it, whatever the filters or the fold of the muted Channels hid.
    /// Returns its newest Topic.
    pub(crate) fn reveal_channel(&mut self, channel: ChannelId) -> Option<ConversationKey> {
        self.close_channel_filter();
        self.channel_topic_filter = None;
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
        filter: Option<&ChannelFilter>,
    ) -> Option<Shown<'a>> {
        // Read the UI-local set, not `channel.expanded`: a header click changes the set at once,
        // while the projected row only catches up on the next `sync_from_app_state`.
        let expanded = !self
            .active_account()
            .is_some_and(|a| self.is_channel_collapsed(a, channel.id));
        let mut topics: Vec<usize> = Vec::new();
        let (mut browsed, mut has_typos) = (expanded, false);
        if let Some(filter) = filter {
            let found = filter.find(self.tr(), channel)?;
            topics = found.topics;
            browsed |= found.all_topics;
            has_typos = found.has_typos;
        }
        let mut no_matching_topics = false;
        let topic_filter = self.channel_topic_filter.as_ref();
        if let Some(f) = topic_filter.filter(|f| f.channel_id == channel.id) {
            let typed = f.query.text.trim();
            browsed = typed.is_empty();
            if !browsed {
                if topics.is_empty() {
                    topics.extend(0..channel.topics.len());
                }
                topics = self.matching_topics(channel, &topics, typed);
                no_matching_topics = topics.is_empty();
            }
        }
        if topics.is_empty() && browsed {
            topics.extend(
                (0..channel.topics.len())
                    .filter(|&i| i < SIDEBAR_TOPIC_CAP || stays_listed(&channel.topics[i])),
            );
        }
        let count = topics.len();
        let lists_all = self.lists_all_topics(channel.id);
        if !lists_all {
            let mut before = 0;
            topics.retain(|&i| {
                before += 1;
                before <= SIDEBAR_TOPIC_PREVIEW || stays_listed(&channel.topics[i])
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
            has_typos,
            no_matching_topics,
        })
    }

    /// Those of the Topics `among` whose name matches `typed`, with the ones that match only with
    /// typos last.
    fn matching_topics(&self, channel: &ChannelRow, among: &[usize], typed: &str) -> Vec<usize> {
        let query = SearchQuery::new(typed);
        let (mut found, mut close) = (Vec::new(), Vec::new());
        for &i in among {
            let name = display_topic(self.tr(), &channel.topics[i].name);
            match query.match_name(name) {
                Some(matched) if matched.has_typos() => close.push(i),
                Some(_) => found.push(i),
                None => {}
            }
        }
        found.append(&mut close);
        found
    }
}

/// Escape in the sidebar: empties the filter that has focus, and closes it when it is empty already.
/// Without focus it closes the open filter at once. Returns false when Escape means something else:
/// no filter is open, or another field has focus.
pub(crate) fn escape_channel_filter(v: &mut PiluzViewState, tx: &mut Tx) -> bool {
    if !v.sidebar_open.unwrap_or(!v.narrow_window) {
        return false;
    }
    if let Some(f) = &mut v.channel_topic_filter {
        let focused = tx.focus_within(TOPIC_FILTER_INPUT);
        if tx.text_focused() && !focused {
            return false;
        }
        if focused && !f.query.text.is_empty() {
            f.query.replace_text(String::new());
            return true;
        }
        v.channel_topic_filter = None;
        if focused {
            tx.blur();
        }
        return true;
    }
    let focused = tx.focus_within(CHANNEL_FILTER);
    if tx.text_focused() && !focused {
        return false;
    }
    if !v.sidebar_channel_filter.text.is_empty() {
        v.sidebar_channel_filter.replace_text(String::new());
        if !focused {
            v.sidebar_channel_filter_open = false;
        }
        return true;
    }
    if v.sidebar_channel_filter_open || focused {
        v.sidebar_channel_filter_open = false;
        if focused {
            // The field is gone by the time Rune takes focus from it, so this is not told.
            v.sidebar_channel_filter.focused = false;
            tx.blur();
        }
        return true;
    }
    false
}

/// Whether a folded list keeps `topic` past its newest.
fn stays_listed(topic: &TopicRow) -> bool {
    topic.active || topic.has_unsent
}

/// "Show fewer" under a long list of Topics. Folding takes the rows above it away, so the Channel
/// is scrolled to and focus moves to "Show all".
fn fewer_at_end_row<S: HasViewState>(p: &Palette, tr: Tr, ch: &ChannelRow) -> El {
    let id = ch.id;
    let shown = t!(tr, "sidebar.show_fewer_topics");
    // Told apart from the one further up, its sibling.
    let target = format!("#{}, {}", ch.name, t!(tr, "sidebar.end_of_list"));
    let label = name_for(shown, &target);
    small_row(p, "show-fewer-topics-end", shown, label).on_press(move |s: &mut S, tx: &mut Tx| {
        s.view_state_mut().list_all_topics(id, false);
        tx.scroll_into_view_in("sidebar-lists", format!("channel-{}", id.0));
        tx.focus_in(
            format!("channel-{}", id.0),
            "show-all-topics",
            tx.focus_visible(),
        );
    })
}

/// A row of a Channel that is not a Topic, in line with the Topics.
fn small_row(p: &Palette, key: &'static str, shown: &str, label: String) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .h(24.0)
        .pl(TOPIC_INDENT)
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
    p.apply_active_row(
        row()
            .key(format!("topic-{i}"))
            .role("button")
            .label(with_unsent(tr, with_unread(tr, name, unread), t.has_unsent))
            .checked(t.active)
            .h(24.0)
            .pl(TOPIC_INDENT)
            .pr(12.0)
            .center_y()
            .justify_between(),
        t.active,
    )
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
    .children(unsent_mark(p, t.has_unsent))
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

/// A 24 pt button with a magnifying glass that shows and hides a filter.
fn filter_button(p: &Palette, key: String, label: String, help: &'static str, open: bool) -> El {
    el().key(key)
        .role("button")
        .label(label)
        .help(help)
        .expanded(open)
        .size(24.0, 24.0)
        .shrink_by(0.0)
        .radius(6.0)
        .center()
        .fill(if open { p.raised } else { Color::TRANSPARENT })
        .child(
            icon(&SEARCH, 16.0)
                .key("icon")
                .color(if open { p.text } else { p.text_muted })
                .a11y_hidden(),
        )
}

/// Opens the filter over the Topics of Channel `id`, or closes it. It shows on hover, and `always`
/// when it has to be seen without it.
fn filter_topics_button<S: HasViewState>(
    p: &Palette,
    tr: Tr,
    id: ChannelId,
    hashed: &str,
    filtering_this: bool,
    always: bool,
) -> El {
    let shown = t!(tr, "sidebar.filter_topics");
    filter_button(
        p,
        filter_button_key(id),
        name_for(shown, hashed),
        shown,
        filtering_this,
    )
    .hover(p.hairline)
    .group_opacity(if filtering_this || always { 1.0 } else { 0.0 }, 1.0)
    .on_press(move |s: &mut S, tx: &mut Tx| {
        let v = s.view_state_mut();
        if filtering_this {
            v.channel_topic_filter = None;
        } else {
            v.open_channel_topic_filter(id, tx);
        }
    })
}

/// The field under a Channel's header that filters its Topics, and the button that closes it.
fn topic_filter_field<S: HasViewState>(
    p: &Palette,
    tr: Tr,
    f: &ChannelTopicFilterState,
    hashed: &str,
) -> El {
    let id = f.channel_id;
    let shown = t!(tr, "sidebar.filter_topics");
    let clear_label = if f.query.text.is_empty() {
        name_for(t!(tr, "help.close"), hashed)
    } else {
        name_for(t!(tr, "sidebar.filter_clear"), hashed)
    };
    row()
        .key("channel-topic-filter")
        .role("search")
        .label(name_for(shown, hashed))
        .w_full()
        .pl(24.0)
        .pr(12.0)
        .pt(2.0)
        .pb(4.0)
        .gap(4.0)
        .center_y()
        .child(
            single_line_input(p, &f.query, SMALL, TOPIC_FILTER_INPUT, shown, shown)
                .label(name_for(shown, hashed))
                .grow(1.0)
                .min_w(0.0)
                .h(26.0)
                .px(8.0)
                .radius(13.0)
                .fill(p.window)
                .on_edit_opt(|s: &mut S| {
                    let f = s.view_state_mut().channel_topic_filter.as_mut();
                    f.map(|f| &mut f.query)
                }),
        )
        .child(
            action_button(p, "channel-topic-filter-clear", "×", &clear_label)
                .shrink_by(0.0)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    s.view_state_mut().channel_topic_filter = None;
                    tx.focus_in(
                        format!("channel-{}", id.0),
                        filter_button_key(id),
                        tx.focus_visible(),
                    );
                }),
        )
}

/// A Channel with its header and its Topics. In the header, the chevron folds the Topics and the
/// name opens the view of the Channel. It also has a button that filters the Topics and one that
/// opens a menu with what else can be done with the Channel, both shown while the pointer
/// or keyboard focus is on the header. In [`ChannelIndicatorStyle::Card`] both lie on a card in the
/// Channel's color.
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
    let indicator_style = v.shared.prefs.channel_indicator_style;
    let color = ch.color.as_deref().and_then(parse_hex_color);
    let card = (indicator_style == ChannelIndicatorStyle::Card)
        .then(|| ChannelCard::new(color, ch.muted, p));
    // For what is under the header. The header has its own further down.
    let p = card.as_ref().map_or(p, |card| &card.topics);
    let mut topics: Vec<El> = shown
        .topics
        .iter()
        .filter_map(|&i| Some(topic_row::<S>(p, tr, id, i, ch.topics.get(i)?)))
        .collect();
    if let Some(more) = shown.more {
        // "Show fewer" takes the place "Show all" was pressed in, so it needs no scrolling to.
        // That is after the rows the folded list has: the newest and those that stay.
        let at = match more {
            More::Show => topics.len(),
            More::Hide => {
                let listed = shown.topics.iter().enumerate();
                listed
                    .filter(|&(n, &i)| {
                        n < SIDEBAR_TOPIC_PREVIEW || ch.topics.get(i).is_some_and(stays_listed)
                    })
                    .count()
            }
        };
        let below = topics.len().saturating_sub(at);
        topics.insert(at, more_row::<S>(p, tr, ch, shown.count, more));
        // Far below it, a second one saves scrolling back up.
        if more == More::Hide && below > SIDEBAR_FOLD_AT_END {
            topics.push(fewer_at_end_row::<S>(p, tr, ch));
        }
    }
    let filtering_this = v.filters_topics_of(id);
    let open =
        v.channel_menu() == Some(id) || v.channel_customize().is_some_and(|c| c.channel_id == id);
    let topic_filter = v.channel_topic_filter.as_ref().filter(|_| filtering_this);
    let filter_field = topic_filter.map(|f| topic_filter_field::<S>(p, tr, f, &hashed));
    let no_matches = shown.no_matching_topics.then(|| {
        empty_label(
            p,
            "channel-topics-no-matches",
            t!(tr, "sidebar.filter_topics_empty"),
        )
        .pl(TOPIC_INDENT)
        .pr(12.0)
        .role("status")
    });
    let p = card.as_ref().map_or(p, |card| &card.header);
    // The menu takes the hover from the header, which would fade this button out next to it.
    let always = open || touch;
    let filter_topics = filter_topics_button::<S>(p, tr, id, &hashed, filtering_this, always);
    let hides_unsent = shown.hides_unsent();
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
        .group_opacity(if always { 1.0 } else { 0.0 }, 1.0)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            let v = s.view_state_mut();
            v.emoji_picker = None;
            v.open_overlay(ActiveOverlay::ChannelMenu(id));
            tx.focus_when_shown(NEW_TOPIC, tx.focus_visible());
        })
        .child(
            icon(&DOTS, 16.0)
                .key("icon")
                .color(p.text_muted)
                .a11y_hidden(),
        );
    // The name and the buttons sit side by side in a plain row: a button inside another button is
    // not reachable on its own by assistive technology.
    let topics_shown = shown.expanded || !shown.topics.is_empty() || filtering_this;
    let toggle_label = t!(tr, "channel.topics");
    let toggle = el()
        .key("toggle")
        .role("button")
        .label(name_for(toggle_label, &hashed))
        .expanded(topics_shown)
        .size(24.0, 24.0)
        .shrink_by(0.0)
        .radius(6.0)
        .center()
        .hover(p.hairline)
        .on_press(move |s: &mut S| s.view_state_mut().toggle_channel(id))
        .child(
            icon(
                if topics_shown {
                    &CHEVRON_DOWN
                } else {
                    &CHEVRON_RIGHT
                },
                14.0,
            )
            .key("icon")
            .color(p.text_faint)
            .a11y_hidden(),
        );
    let active = v.open_channel_view() == Some(id);
    let account = v.active_account();
    let marker = account.map_or(ChannelMarker::Default, |account| {
        v.shared.prefs.channel_marker(account, id)
    });
    let custom_emoji = account.and_then(|account| v.shared.prefs.channel_emoji(account, id));
    let indicator = match (marker, custom_emoji, indicator_style) {
        (ChannelMarker::Default, Some(emoji), _) => Some(channel_emoji_indicator(emoji)),
        (ChannelMarker::Default, None, ChannelIndicatorStyle::Dot) => color.map(dot),
        (ChannelMarker::Default, None, ChannelIndicatorStyle::Square) => color.map(square),
        // Drawn as part of the name, so it has to be as legible.
        (ChannelMarker::Hash, ..) => {
            let ink = match &card {
                Some(card) => card.marker,
                None => color.map_or(p.text_muted, |color| legible_channel_color(color, p)),
            };
            marker_shape(marker, ink)
        }
        _ => marker_shape(marker, color.unwrap_or(p.text_muted)),
    };
    // The hash marker stands for the one the name starts with.
    let shown_name = if marker == ChannelMarker::Hash {
        ch.name.clone()
    } else {
        hashed.clone()
    };
    let name_color = channel_name_color(ch.muted, ch.color.as_deref(), indicator_style, p);
    let name = row()
        .key("open")
        .role("button")
        .label(with_unsent(
            tr,
            with_unread(tr, &hashed, ch.unread),
            hides_unsent,
        ))
        .checked(active)
        .h_full()
        .grow(1.0)
        .min_w(0.0)
        .gap(8.0)
        // The chevron has room around it already.
        .ml(-4.0)
        .center_y()
        .on_press(open_channel::<S>(id))
        .children(indicator)
        .child(
            text(shown_name)
                .key("name")
                .font(BODY)
                .color(name_color)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        );
    let has_rows = filter_field.is_some() || no_matches.is_some() || !topics.is_empty();
    let mut header = row()
        .key("header")
        .w_full()
        .h(28.0)
        .pl(4.0)
        .pr(12.0)
        .gap(4.0)
        .center_y();
    let mut whole = col().key(format!("channel-{}", id.0));
    if let Some(card) = &card {
        // The rows lie inside the border, and the last one clear of the rounded corners.
        let inner = CARD_RADIUS - 1.0;
        let below = if has_rows { 0.0 } else { inner };
        header = header.corners([inner, inner, below, below]);
        whole = whole
            .mx(6.0)
            .my(2.0)
            .padding(1.0)
            .pb(if has_rows { 5.0 } else { 1.0 })
            .radius(CARD_RADIUS)
            .fill(card.fill)
            .border(1.0, card.border);
    }
    whole
        .child(
            p.apply_active_row(header, active)
                .hover_group()
                .child(toggle)
                .child(name)
                .child(filter_topics)
                .child(actions)
                .children(unsent_mark(p, hides_unsent))
                // Last, so it lines up with the Topics' counts.
                .children(unread_badge(p, ch.unread)),
        )
        .children(filter_field)
        .children(no_matches)
        .children(topics)
}

/// Key of the button that filters a Channel's Topics.
fn filter_button_key(id: ChannelId) -> String {
    format!("channel-filter-{}", id.0)
}

/// Key of the button that opens a Channel's menu.
fn actions_key(id: ChannelId) -> String {
    format!("channel-actions-{}", id.0)
}

/// Closes a Channel's menu and hands focus back to the button that opened it.
fn close_channel_menu(v: &mut PiluzViewState, tx: &mut Tx) {
    if let Some(id) = v.channel_menu() {
        v.close_overlay();
        tx.focus_in(
            format!("channel-{}", id.0),
            actions_key(id),
            tx.focus_visible(),
        );
    }
}

fn channel_menu_key<S: HasViewState>(s: &mut S, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let v = s.view_state_mut();
    if let Some(handled) = handle_global_chord(v, ev, tx) {
        return handled;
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
        .any(|c| Some(c.id) == v.channel_menu() && c.unread > 0);
    let keys: Vec<String> = [
        Some(NEW_TOPIC),
        Some(FILTER_TOPICS),
        unread.then_some(MARK_READ),
        Some(CUSTOMIZE),
        Some(MUTE),
    ]
    .into_iter()
    .flatten()
    .map(str::to_owned)
    .collect();
    focus_step(tx, &keys, delta);
    true
}

/// Closes the Channel customization popover and hands focus back to the Channel's menu button.
fn close_channel_customize(v: &mut PiluzViewState, tx: &mut Tx) {
    if let Some(state) = v.channel_customize() {
        let id = state.channel_id;
        v.close_overlay();
        tx.focus_in(
            format!("channel-{}", id.0),
            actions_key(id),
            tx.focus_visible(),
        );
    }
}

fn channel_customize_key<S: HasViewState>(s: &mut S, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let v = s.view_state_mut();
    if let Some(handled) = handle_global_chord(v, ev, tx) {
        return handled;
    }
    if ev.key == Key::Escape {
        close_channel_customize(v, tx);
        return true;
    }
    false
}

fn channel_menu_item(p: &Palette, key: &'static str, shown: &str, hashed: &str) -> El {
    menu_text_item(p, key, shown, name_for(shown, hashed), p.text)
}

/// The open Channel menu, under that Channel's button.
pub(crate) fn channel_menu<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> Option<El> {
    let id = v.channel_menu()?;
    let ch = v.sidebar.channels.iter().find(|c| c.id == id)?;
    let tr = v.tr();
    let hashed = format!("#{}", ch.name);
    let name = ch.name.clone();
    let new_topic = channel_menu_item(p, NEW_TOPIC, t!(tr, "sidebar.new_topic"), &hashed)
        .autofocus()
        .on_press(move |s: &mut S, tx: &mut Tx| {
            let v = s.view_state_mut();
            v.close_overlay();
            v.enter_new_topic(id, name.clone());
            tx.focus_when_shown("topic-name", true);
        });
    let filter_topics =
        channel_menu_item(p, FILTER_TOPICS, t!(tr, "sidebar.filter_topics"), &hashed).on_press(
            move |s: &mut S, tx: &mut Tx| {
                s.view_state_mut().open_channel_topic_filter(id, tx);
            },
        );
    let mark_read = (ch.unread > 0).then(|| {
        channel_menu_item(p, MARK_READ, t!(tr, "sidebar.mark_read"), &hashed).on_press(
            move |s: &mut S, tx: &mut Tx| {
                let v = s.view_state_mut();
                close_channel_menu(v, tx);
                v.push_action(UiAction::MarkChannelRead(id));
            },
        )
    });
    let customize = channel_menu_item(p, CUSTOMIZE, t!(tr, "sidebar.customize_channel"), &hashed)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            let v = s.view_state_mut();
            v.open_overlay(ActiveOverlay::ChannelCustomize(ChannelCustomizeState {
                channel_id: id,
                emoji_category: 0,
            }));
            tx.focus_when_shown("channel-customize-close", tx.focus_visible());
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
                v.close_overlay();
                tx.focus_when_shown("muted-channels-toggle", tx.focus_visible());
            } else {
                close_channel_menu(v, tx);
            }
            v.push_action(UiAction::SetChannelMuted {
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
            .child(filter_topics)
            .children(mark_read)
            .child(customize)
            .child(mute)
            .anchored_fit(actions_key(id), Side::Bottom, Align::Start, 4.0),
    )
}

fn color_swatch<S: HasViewState>(
    p: &Palette,
    id: ChannelId,
    key: String,
    hex: &str,
    selected: bool,
) -> El {
    let fill = parse_hex_color(hex).unwrap_or(p.accent);
    let check_ink = if contrast_ratio(Color::WHITE, fill) >= contrast_ratio(Color::BLACK, fill) {
        Color::WHITE
    } else {
        Color::BLACK
    };
    let color_str = hex.to_owned();
    el().key(key)
        .role("radio")
        .label(hex.to_owned())
        .checked(selected)
        .size(24.0, 24.0)
        .shrink_by(0.0)
        .radius(12.0)
        .center()
        .fill(fill)
        .border(
            if selected { 2.0 } else { 1.0 },
            if selected { p.text } else { p.hairline },
        )
        .on_press(move |s: &mut S| {
            s.view_state_mut().push_action(UiAction::SetChannelColor {
                channel_id: id,
                color: color_str.clone(),
            });
        })
        .children(selected.then(|| {
            icon(&CHECK, 12.0)
                .key("check")
                .color(check_ink)
                .a11y_hidden()
        }))
}

/// The Channel customization popover: lets the user pick a Zulip-synced `#rrggbb` color and a local
/// marker for the Channel, which is a shape or a representative emoji.
pub(crate) fn channel_customize<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> Option<El> {
    let state = v.channel_customize()?;
    let id = state.channel_id;
    let ch = v.sidebar.channels.iter().find(|c| c.id == id)?;
    let tr = v.tr();
    let hashed = format!("#{}", ch.name);
    let current_color = ch.color.as_deref().and_then(normalize_hex_color);
    let active_account = v.active_account().cloned();
    let current_emoji = active_account
        .as_ref()
        .and_then(|account| v.shared.prefs.channel_emoji(account, id));

    let extra_swatch = current_color
        .as_deref()
        .filter(|hex| !CHANNEL_COLOR_PALETTE.contains(hex))
        .map(|hex| color_swatch::<S>(p, id, "channel-color-current".to_owned(), hex, true));
    let swatches = CHANNEL_COLOR_PALETTE
        .iter()
        .enumerate()
        .map(|(i, &hex)| {
            let selected = current_color.as_deref() == Some(hex);
            color_swatch::<S>(p, id, format!("channel-color-{i}"), hex, selected)
        })
        .chain(extra_swatch);

    let cat_index = state
        .emoji_category
        .min(CHANNEL_EMOJI_CATEGORIES.len().saturating_sub(1));
    let cat_tabs = CHANNEL_EMOJI_CATEGORIES.iter().enumerate().map(|(i, cat)| {
        let label = (cat.label)(tr);
        let on = i == cat_index;
        el().key(format!("channel-emoji-cat-{i}"))
            .role("tab")
            .label(label)
            .checked(on)
            .focus_selected(on)
            .h(24.0)
            .px(8.0)
            .radius(6.0)
            .center()
            .fill(if on {
                p.accent.alpha(0.2)
            } else {
                Color::TRANSPARENT
            })
            .hover(p.raised)
            .on_press(move |s: &mut S| {
                if let Some(custom) = s.view_state_mut().channel_customize_mut() {
                    custom.emoji_category = i;
                }
            })
            .child(
                text(label)
                    .key("label")
                    .font(SMALL)
                    .color(if on { p.text } else { p.text_muted })
                    .a11y_hidden(),
            )
    });

    let active_cat = &CHANNEL_EMOJI_CATEGORIES[cat_index];
    let active_cat_label = (active_cat.label)(tr);
    let emoji_buttons = active_cat.emojis.iter().enumerate().map(|(i, &emoji)| {
        let selected = current_emoji == Some(emoji);
        let account = active_account.clone();
        el().key(format!("channel-emoji-{i}"))
            .role("radio")
            .label(emoji)
            .checked(selected)
            .size(30.0, 30.0)
            .shrink_by(0.0)
            .radius(6.0)
            .center()
            .fill(if selected {
                p.accent.alpha(0.2)
            } else {
                Color::TRANSPARENT
            })
            .hover(p.raised)
            .on_press(move |s: &mut S| {
                if let Some(account_id) = account.clone() {
                    s.view_state_mut()
                        .set_channel_emoji(account_id, id, Some(emoji.to_owned()));
                }
            })
            .child(text(emoji).key("glyph").font(BODY).a11y_hidden())
    });

    let clear_emoji = current_emoji.is_some().then(|| {
        let clear_label = t!(tr, "channel.customize_emoji_clear");
        let account = active_account.clone();
        small_button(p, "channel-emoji-clear", clear_label, clear_label, false).on_press(
            move |s: &mut S| {
                if let Some(account_id) = account.clone() {
                    s.view_state_mut().set_channel_emoji(account_id, id, None);
                }
            },
        )
    });

    let color_label = t!(tr, "channel.customize_color");
    let marker_label = t!(tr, "channel.customize_marker");
    let emoji_label = t!(tr, "channel.customize_emoji");
    let close_label = name_for(t!(tr, "help.close"), &hashed);

    Some(
        col()
            .key("channel-customize")
            .role("dialog")
            .label(name_for(t!(tr, "sidebar.customize_channel"), &hashed))
            .modal_tx(true, |s: &mut S, tx: &mut Tx| {
                close_channel_customize(s.view_state_mut(), tx);
            })
            .key_layer(channel_customize_key::<S>)
            .w(248.0)
            .padding(10.0)
            .gap(10.0)
            .radius(10.0)
            .fill(p.sidebar)
            .border(1.0, p.hairline)
            .child(
                row()
                    .key("channel-customize-header")
                    .w_full()
                    .gap(6.0)
                    .center_y()
                    .justify_between()
                    .child(
                        text(hashed)
                            .key("title")
                            .font(BODY)
                            .color(p.text)
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate(),
                    )
                    .child(
                        action_button(p, "channel-customize-close", "×", &close_label)
                            .autofocus()
                            .on_press(|s: &mut S, tx: &mut Tx| {
                                close_channel_customize(s.view_state_mut(), tx);
                            }),
                    ),
            )
            // As tall as its sections, until the popover has no more room in the window.
            .child(
                col()
                    .key("channel-customize-body")
                    .w_full()
                    .shrink()
                    .min_h(0.0)
                    .gap(10.0)
                    .scroll(ScrollSpec::default())
                    .child(
                        col()
                            .key("channel-color-section")
                            .w_full()
                            .shrink_by(0.0)
                            .gap(6.0)
                            .child(
                                text(color_label)
                                    .key("label")
                                    .font(SECTION)
                                    .color(p.text_faint),
                            )
                            .child(
                                row()
                                    .key("channel-color-swatches")
                                    .role("radiogroup")
                                    .label(color_label)
                                    .w_full()
                                    .flex_wrap()
                                    .gap(6.0)
                                    .children(swatches),
                            ),
                    )
                    .child(
                        col()
                            .key("channel-marker-section")
                            .w_full()
                            .shrink_by(0.0)
                            .gap(6.0)
                            .child(
                                text(marker_label)
                                    .key("label")
                                    .font(SECTION)
                                    .color(p.text_faint),
                            )
                            .child(
                                row()
                                    .key("channel-markers")
                                    .role("radiogroup")
                                    .label(marker_label)
                                    .w_full()
                                    .flex_wrap()
                                    .gap(4.0)
                                    .children(marker_choices::<S>(p, v, ch)),
                            ),
                    )
                    .child(
                        col()
                            .key("channel-emoji-section")
                            .w_full()
                            .shrink_by(0.0)
                            .gap(6.0)
                            .child(
                                row()
                                    .key("channel-emoji-header")
                                    .w_full()
                                    .center_y()
                                    .justify_between()
                                    .child(
                                        text(emoji_label)
                                            .key("label")
                                            .font(SECTION)
                                            .color(p.text_faint),
                                    )
                                    .children(clear_emoji),
                            )
                            .child(
                                row()
                                    .key("channel-emoji-categories")
                                    .role("tablist")
                                    .label(emoji_label)
                                    .w_full()
                                    .flex_wrap()
                                    .gap(2.0)
                                    .children(cat_tabs),
                            )
                            .child(
                                row()
                                    .key("channel-emoji-grid")
                                    .role("radiogroup")
                                    .label(active_cat_label)
                                    .w_full()
                                    .flex_wrap()
                                    .gap(4.0)
                                    .children(emoji_buttons),
                            ),
                    ),
            )
            .anchored_fit(actions_key(id), Side::Bottom, Align::Start, 4.0),
    )
}

/// The shapes a Channel can have before its name, and the choice to leave it to the style.
fn marker_choices<S: HasViewState>(p: &Palette, v: &PiluzViewState, ch: &ChannelRow) -> Vec<El> {
    let tr = v.tr();
    let id = ch.id;
    let account = v.active_account();
    let prefs = &v.shared.prefs;
    let marker = account.map_or(ChannelMarker::Default, |a| prefs.channel_marker(a, id));
    // An emoji takes the place of a shape, so then none is chosen.
    let current = (marker != ChannelMarker::Default
        || account.is_none_or(|a| prefs.channel_emoji(a, id).is_none()))
    .then_some(marker);
    let color = ch.color.as_deref().and_then(parse_hex_color);
    let ink = color.unwrap_or(p.text_muted);
    ChannelMarker::ALL
        .into_iter()
        .map(|marker| {
            let (key, label) = match marker {
                ChannelMarker::Default => (
                    "channel-marker-default",
                    t!(tr, "channel.customize_marker_default"),
                ),
                ChannelMarker::Dot => {
                    ("channel-marker-dot", t!(tr, "channel.customize_marker_dot"))
                }
                ChannelMarker::Square => (
                    "channel-marker-square",
                    t!(tr, "channel.customize_marker_square"),
                ),
                ChannelMarker::Diamond => (
                    "channel-marker-diamond",
                    t!(tr, "channel.customize_marker_diamond"),
                ),
                ChannelMarker::Hash => (
                    "channel-marker-hash",
                    t!(tr, "channel.customize_marker_hash"),
                ),
                ChannelMarker::None => (
                    "channel-marker-none",
                    t!(tr, "channel.customize_marker_none"),
                ),
            };
            let picture = match marker {
                ChannelMarker::Default => Some(marker_icon("icon", &AUTO, 16.0, p.text_muted)),
                ChannelMarker::None => Some(marker_icon("icon", &NO_MARKER, 16.0, p.text_muted)),
                ChannelMarker::Hash => marker_shape(marker, legible_channel_color(ink, p)),
                _ => marker_shape(marker, ink),
            };
            let on = current == Some(marker);
            let account = account.cloned();
            el().key(key)
                .role("radio")
                .label(label)
                .help(label)
                .checked(on)
                .size(30.0, 30.0)
                .shrink_by(0.0)
                .radius(6.0)
                .center()
                .fill(if on {
                    p.accent.alpha(0.2)
                } else {
                    Color::TRANSPARENT
                })
                .border(1.0, if on { p.accent } else { Color::TRANSPARENT })
                .hover(p.raised)
                .on_press(move |s: &mut S| {
                    if let Some(account_id) = account.clone() {
                        s.view_state_mut()
                            .set_channel_marker(account_id, id, marker);
                    }
                })
                .children(picture)
        })
        .collect()
}

/// A representative emoji drawn before a Channel's name in place of the color dot.
fn channel_emoji_indicator(emoji: &str) -> El {
    el().key("channel-emoji")
        .size(16.0, 16.0)
        .shrink_by(0.0)
        .center()
        .a11y_hidden()
        .child(text(emoji.to_owned()).key("glyph").font(SMALL))
}

/// Computes the text color for a Channel name in the sidebar.
pub(crate) fn channel_name_color(
    muted: bool,
    color: Option<&str>,
    style: ChannelIndicatorStyle,
    p: &Palette,
) -> Color {
    if muted {
        p.text_faint
    } else if style == ChannelIndicatorStyle::ColoredName {
        color
            .and_then(parse_hex_color)
            .map(|c| legible_channel_color(c, p))
            .unwrap_or(p.text)
    } else {
        p.text
    }
}

/// A dot in a Channel's colour, if it has one that can be drawn.
pub(crate) fn color_dot(color: Option<&str>) -> Option<El> {
    color.and_then(parse_hex_color).map(dot)
}

fn dot(color: Color) -> El {
    el().key("color")
        .size(8.0, 8.0)
        .radius(4.0)
        .shrink_by(0.0)
        .fill(color)
        .a11y_hidden()
}

fn square(color: Color) -> El {
    el().key("color-square")
        .size(10.0, 10.0)
        .radius(3.0)
        .shrink_by(0.0)
        .fill(color)
        .a11y_hidden()
}

fn marker_icon(key: &'static str, picture: &'static Icon, size: f32, ink: Color) -> El {
    icon(picture, size)
        .key(key)
        .color(ink)
        .shrink_by(0.0)
        .a11y_hidden()
}

/// The shape of `marker` in `ink`. [`ChannelMarker::Default`] and [`ChannelMarker::None`] have none.
fn marker_shape(marker: ChannelMarker, ink: Color) -> Option<El> {
    Some(match marker {
        ChannelMarker::Default | ChannelMarker::None => return None,
        ChannelMarker::Dot => dot(ink),
        ChannelMarker::Square => square(ink),
        ChannelMarker::Diamond => marker_icon("color-diamond", &DIAMOND, 11.0, ink),
        ChannelMarker::Hash => marker_icon("color-hash", &HASH, 14.0, ink),
    })
}

fn filter_text<S: HasViewState>(s: &mut S) -> &mut TextEdit {
    let v = s.view_state_mut();
    v.sidebar_channel_filter_open = true;
    &mut v.sidebar_channel_filter
}

fn filter_field<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let tr = v.tr();
    let label = t!(tr, "sidebar.filter");
    let clear_label = if v.sidebar_channel_filter.text.is_empty() {
        name_for(t!(tr, "help.close"), label)
    } else {
        t!(tr, "sidebar.filter_clear").to_owned()
    };
    let clear = action_button(p, "sidebar-channel-filter-clear", "×", &clear_label)
        .shrink_by(0.0)
        .on_press(|s: &mut S, tx: &mut Tx| {
            s.view_state_mut().close_channel_filter();
            tx.focus(TOGGLE_FILTER, tx.focus_visible());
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
            single_line_input(
                p,
                &v.sidebar_channel_filter,
                SMALL,
                CHANNEL_FILTER,
                label,
                label,
            )
            .grow(1.0)
            .min_w(0.0)
            .h(28.0)
            .px(10.0)
            .radius(14.0)
            .fill(p.window)
            .on_edit(filter_text::<S>),
        )
        .child(clear)
}

/// Folds the muted Channels from the end of a long list of them.
fn hide_muted_row<S: HasViewState>(p: &Palette, tr: Tr) -> El {
    let shown = t!(tr, "sidebar.hide_muted_channels");
    crate::view::sidebar_action_row(p, "hide-muted-channels", shown).on_press(
        |s: &mut S, tx: &mut Tx| {
            s.view_state_mut().unfold_muted_channels(false);
            tx.scroll_into_view_in("sidebar-lists", "muted-channels-toggle");
            tx.focus("muted-channels-toggle", tx.focus_visible());
        },
    )
}

/// Folds or unfolds the muted Channels under it. While they are `held` open a press does nothing: it
/// would show no change and still fold them later.
fn muted_toggle<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    count: usize,
    unfolded: bool,
    held: bool,
    hides_unsent: bool,
) -> El {
    let shown = t!(v.tr(), "sidebar.muted_channels", count = count);
    let chevron = if unfolded {
        &CHEVRON_DOWN
    } else {
        &CHEVRON_RIGHT
    };
    row()
        .key("muted-channels-toggle")
        .role("button")
        .label(with_unsent(v.tr(), shown.clone(), hides_unsent))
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
        .children(unsent_mark(p, hides_unsent))
}

/// The Channels heading, with the [`toggle_filter_button`] and the [`toggle_all_button`] at its end
/// when there are any. The row is as high without them, or the filter under it would jump as it is
/// typed in.
fn channels_header(
    p: &Palette,
    v: &PiluzViewState,
    tr: Tr,
    buttons: impl IntoIterator<Item = El>,
) -> El {
    let heading = t!(tr, "sidebar.channels");
    let size_pt = v.sidebar_section_font_size();
    let row_h = (f32::from(size_pt) + 12.0).max(24.0) + 12.0 + 6.0;
    row()
        .key("channels-header")
        .w_full()
        .h(row_h)
        .mt(8.0)
        .pl(16.0)
        .pr(12.0)
        .pt(12.0)
        .pb(6.0)
        .gap(4.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], p.hairline)
        .justify_between()
        .center_y()
        .child(
            text(heading)
                .key("channels-label")
                .role("heading")
                .font(sidebar_section_style(size_pt))
                .color(p.text_muted)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .help_when_truncated(heading),
        )
        .children(buttons)
}

/// Shows the field that filters the Channels, or empties and hides it.
fn toggle_filter_button<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> El {
    let label = t!(v.tr(), "sidebar.filter");
    let open = v.shows_channel_filter();
    filter_button(p, TOGGLE_FILTER.to_owned(), label.to_owned(), label, open)
        .hover(if open { p.hairline } else { p.raised })
        .on_press(|s: &mut S, tx: &mut Tx| {
            let v = s.view_state_mut();
            if v.shows_channel_filter() {
                v.close_channel_filter();
            } else {
                v.channel_topic_filter = None;
                v.sidebar_channel_filter_open = true;
                tx.focus_when_shown(CHANNEL_FILTER, true);
            }
        })
}

/// Collapses every Channel, or expands them with `expand`. `folds_away` says that collapsing leaves
/// no Channel with Topics in the list, and so takes this button away.
fn toggle_all_button<S: HasViewState>(p: &Palette, tr: Tr, expand: bool, folds_away: bool) -> El {
    let (label, picture) = if expand {
        (t!(tr, "sidebar.expand_all"), &EXPAND_ALL)
    } else {
        (t!(tr, "sidebar.collapse_all"), &COLLAPSE_ALL)
    };
    el().key("toggle-all-channels")
        .role("button")
        .label(label)
        .help(label)
        .size(24.0, 24.0)
        .shrink_by(0.0)
        .radius(6.0)
        .center()
        .hover(p.raised)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            s.view_state_mut().set_all_channels_expanded(expand);
            if folds_away && !expand {
                tx.focus_when_shown("muted-channels-toggle", tx.focus_visible());
            }
        })
        .child(
            icon(picture, 16.0)
                .key("icon")
                .color(p.text_muted)
                .a11y_hidden(),
        )
}

/// The Channels heading and everything under it.
pub(crate) fn channels_section<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    touch: bool,
) -> Vec<El> {
    let tr = v.tr();
    let channels = &v.sidebar.channels;
    // Skeleton bars only stand in before any Organization exists; a connected Organization with
    // nothing to list says so.
    if !v.status.has_accounts {
        let mut out = vec![channels_header(p, v, tr, None)];
        out.extend(skeleton_rows(
            p,
            "channel-skeleton",
            &[120.0, 92.0, 140.0, 76.0, 108.0],
        ));
        return out;
    }
    let filter = ChannelFilter::new(&v.sidebar_channel_filter.text, channels);
    let mut shown: Vec<_> = channels
        .iter()
        .filter_map(|c| v.shown_channel(c, filter.as_ref()))
        .collect();
    // Stable: each part keeps the order of the sidebar.
    shown.sort_by_key(|shown| shown.has_typos);
    let (muted, listed): (Vec<_>, Vec<_>) =
        shown.into_iter().partition(|shown| shown.channel.muted);
    let open = v.shown_channel_id();
    let has_open = |shown: &Shown<'_>| open == Some(shown.channel.id);
    let held_without_topic_filter = filter.is_some() || muted.iter().any(has_open);
    // The muted Channels cannot be folded now.
    let held = held_without_topic_filter
        || muted
            .iter()
            .any(|shown| v.filters_topics_of(shown.channel.id));
    let unfolded = held
        || v.active_account()
            .and_then(|account| v.muted_channels_expanded.get(account))
            .is_some_and(|unfolded| *unfolded);

    let has_topics = |shown: &&Shown<'_>| !shown.channel.topics.is_empty();
    let mut visible = listed
        .iter()
        .chain(muted.iter().filter(|_| unfolded))
        .filter(has_topics)
        .peekable();
    let toggle_all = visible.peek().is_some().then(|| {
        let expand = !visible.any(|shown| shown.expanded);
        // Collapsing them all closes the filter over one Channel's Topics.
        let folds_away =
            !held_without_topic_filter && !listed.iter().any(|shown| has_topics(&shown));
        toggle_all_button::<S>(p, tr, expand, folds_away)
    });

    let toggle_filter = (!channels.is_empty()).then(|| toggle_filter_button::<S>(p, v));
    let buttons = toggle_filter.into_iter().chain(toggle_all);
    let mut out = vec![channels_header(p, v, tr, buttons)];
    if !channels.is_empty() && v.shows_channel_filter() {
        out.push(filter_field::<S>(p, v));
    }
    out.extend(
        composer::topics_error_banner::<S>(p, v)
            .map(|banner| col().key("topics-error-row").px(12.0).pb(6.0).child(banner)),
    );
    if channels.is_empty() {
        out.push(empty_label(
            p,
            "channels-empty",
            t!(tr, "sidebar.no_channels"),
        ));
    } else if muted.is_empty() && listed.is_empty() {
        out.push(
            empty_label(p, "channels-no-matches", t!(tr, "sidebar.filter_empty")).role("status"),
        );
    }
    out.extend(
        listed
            .iter()
            .map(|shown| channel_row::<S>(p, v, shown, touch)),
    );
    if !muted.is_empty() {
        let has_unsent = |shown: &Shown<'_>| shown.channel.topics.iter().any(|t| t.has_unsent);
        let hides_unsent = !unfolded && muted.iter().any(has_unsent);
        out.push(muted_toggle::<S>(
            p,
            v,
            muted.len(),
            unfolded,
            held,
            hides_unsent,
        ));
        if unfolded {
            out.extend(
                muted
                    .iter()
                    .map(|shown| channel_row::<S>(p, v, shown, touch)),
            );
            let rows: usize = muted.iter().map(|shown| 1 + shown.topics.len()).sum();
            if !held && rows > SIDEBAR_FOLD_AT_END {
                out.push(hide_muted_row::<S>(p, tr));
            }
        }
    }
    out.push(channel_browser::browse_button::<S>(p, tr));
    out
}
