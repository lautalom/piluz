use rune::{Align, El, Icon, Key, KeyEvent, Side, Tx, col, el, row, text};
use rune_i18n::{DateSkeleton, TimeZone};
use zmodel::{ConversationKey, MessageId, UiAction, VisibilityPolicy};

use crate::composer::EmojiPickerTarget;
use crate::emoji::{EmojiEntry, UNICODE_EMOJI, UnicodeEmoji};
use crate::forward;
use crate::i18n::t;
use crate::icons::REACT;
use crate::menu::{focus_step, menu_step, menu_text_item};
use crate::settings::icon_button;
use crate::shortcuts::handle_global_chord;
use crate::state::{HasViewState, MessageRow, PiluzViewState};
use crate::theme::{HEADING, Palette};
use crate::view::{civil_time, current_unix_secs, format_message_time};

const QUICK_REACTIONS: [(&str, &str); 5] = [
    ("react-check", "check"),
    ("react-raised-hands", "raised_hands"),
    ("react-tada", "tada"),
    ("react-eyes", "eyes"),
    ("react-thumbs-up", "thumbs_up"),
];
const ADD_REACTION: &str = "add-reaction";
const FORWARD: &str = "forward";
const MARK_UNREAD: &str = "mark-unread";
const REMIND: &str = "remind";
const FOLLOW_TOPIC: &str = "follow-topic";
const COPY_LINK: &str = "copy-link";
const COPY_TEXT: &str = "copy-text";
const TOGGLE_STAR: &str = "toggle-star";

const HOUR_SECS: i64 = 60 * 60;
const DAY_SECS: i64 = 24 * HOUR_SECS;
const REMIND_AT_HOUR: i64 = 9;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessageMenuState {
    pub message: MessageId,
    pub picks_reminder_time: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReminderTime {
    InHours(i64),
    Tomorrow,
    NextMonday,
}

const REMINDER_TIMES: [(&str, ReminderTime); 4] = [
    ("remind-1-hour", ReminderTime::InHours(1)),
    ("remind-3-hours", ReminderTime::InHours(3)),
    ("remind-tomorrow", ReminderTime::Tomorrow),
    ("remind-monday", ReminderTime::NextMonday),
];

impl ReminderTime {
    pub(crate) fn at(self, now_secs: i64, tz: TimeZone) -> i64 {
        let offset_at = |secs: i64| i64::from(civil_time(secs.saturating_mul(1000), tz).offset);
        let now_offset = offset_at(now_secs);
        let today = (now_secs + now_offset).div_euclid(DAY_SECS);
        let days_ahead = match self {
            Self::InHours(hours) => return now_secs + hours * HOUR_SECS,
            Self::Tomorrow => 1,
            Self::NextMonday => days_until_next_monday(today),
        };
        let wall_clock = (today + days_ahead) * DAY_SECS + REMIND_AT_HOUR * HOUR_SECS;
        wall_clock - offset_at(wall_clock - now_offset)
    }
}

fn days_until_next_monday(days_since_epoch: i64) -> i64 {
    const FIRST_MONDAY_SINCE_EPOCH: i64 = 4;
    7 - (days_since_epoch - FIRST_MONDAY_SINCE_EPOCH).rem_euclid(7)
}

pub(crate) fn reminder_times(now_secs: i64, tz: TimeZone) -> Vec<(&'static str, ReminderTime)> {
    let tomorrow = ReminderTime::Tomorrow.at(now_secs, tz);
    REMINDER_TIMES
        .into_iter()
        .filter(|(_, time)| *time != ReminderTime::NextMonday || time.at(now_secs, tz) != tomorrow)
        .collect()
}

fn quick_emoji(key: &str) -> Option<&'static UnicodeEmoji> {
    let (_, name) = QUICK_REACTIONS.iter().find(|(k, _)| *k == key)?;
    UNICODE_EMOJI.iter().find(|e| e.name == *name)
}

pub(crate) fn encode_hash_component(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!(".{byte:02X}"));
        }
    }
    encoded
}

impl PiluzViewState {
    fn now_secs(&self) -> i64 {
        self.timestamp_now_secs.unwrap_or_else(current_unix_secs)
    }

    pub(crate) fn own_message(&self, id: MessageId) -> Option<&MessageRow> {
        self.conversation.messages.iter().find(|m| m.is_own(id))
    }

    pub(crate) fn message_link(&self, m: &MessageRow) -> String {
        let realm = self.realm_url.trim_end_matches('/');
        let conversation = match &m.conversation {
            ConversationKey::ChannelTopic { channel_id, topic } => {
                let id = channel_id.0;
                let channel = self.all_channels.iter().find(|c| c.id == *channel_id);
                let name = channel.map(|c| c.name.replace(' ', "-"));
                let readable = name.filter(|name| encode_hash_component(name) == *name);
                let hint = readable.map(|name| format!("-{name}")).unwrap_or_default();
                format!("channel/{id}{hint}/topic/{}", encode_hash_component(topic))
            }
            ConversationKey::DirectMessage(users) => {
                let ids: Vec<String> = users.iter().map(|u| u.0.to_string()).collect();
                let kind = if ids.len() >= 3 { "group" } else { "dm" };
                format!("dm/{}-{kind}", ids.join(","))
            }
        };
        format!("{realm}/#narrow/{conversation}/near/{}", m.id.0)
    }

    pub(crate) fn open_message_menu(&mut self, message: MessageId) {
        self.emoji_picker = None;
        self.message_menu = Some(MessageMenuState {
            message,
            picks_reminder_time: false,
        });
        self.messages_version = self.messages_version.wrapping_add(1);
    }

    pub(crate) fn drop_message_menu(&mut self) -> Option<MessageId> {
        let menu = self.message_menu.take()?;
        self.messages_version = self.messages_version.wrapping_add(1);
        Some(menu.message)
    }

    fn follows_topic(&self, conversation: &ConversationKey) -> bool {
        let ConversationKey::ChannelTopic { channel_id, topic } = conversation else {
            return false;
        };
        let topic = topic.to_lowercase();
        self.followed_topics
            .iter()
            .any(|(id, followed)| id == channel_id && *followed == topic)
    }

    fn message_menu_items(&self, menu: MessageMenuState, m: &MessageRow) -> Vec<&'static str> {
        if menu.picks_reminder_time {
            return reminder_times(self.now_secs(), self.timestamp_tz)
                .into_iter()
                .map(|(key, _)| key)
                .collect();
        }
        let in_channel = matches!(m.conversation, ConversationKey::ChannelTopic { .. });
        QUICK_REACTIONS
            .iter()
            .map(|(key, _)| *key)
            .chain([ADD_REACTION, FORWARD, MARK_UNREAD])
            .chain(self.reminders_supported.then_some(REMIND))
            .chain(in_channel.then_some(FOLLOW_TOPIC))
            .chain([COPY_LINK, COPY_TEXT, TOGGLE_STAR])
            .collect()
    }
}

pub(crate) fn menu_button_key(id: MessageId) -> String {
    format!("message-menu-{}", id.0)
}

pub(crate) fn open_menu<S: HasViewState>(id: MessageId) -> impl Fn(&mut S, &mut Tx) + 'static {
    move |s: &mut S, tx: &mut Tx| {
        s.view_state_mut().open_message_menu(id);
        tx.focus_when_shown(FORWARD, tx.focus_visible());
    }
}

pub(crate) fn react_to(v: &mut PiluzViewState, id: MessageId, tx: &mut Tx) {
    v.open_emoji_picker(EmojiPickerTarget::Reaction(id));
    tx.focus_when_shown("emoji-search", false);
}

fn close_menu(v: &mut PiluzViewState, tx: &mut Tx) {
    if let Some(id) = v.drop_message_menu() {
        tx.focus(menu_button_key(id), tx.focus_visible());
    }
}

fn menu_key<S: HasViewState>(s: &mut S, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let v = s.view_state_mut();
    if let Some(handled) = handle_global_chord(v, ev, tx) {
        return handled;
    }
    if ev.key == Key::Escape {
        close_menu(v, tx);
        return true;
    }
    let step = match ev.key {
        Key::Right => Some(if v.is_rtl() { -1 } else { 1 }),
        Key::Left => Some(if v.is_rtl() { 1 } else { -1 }),
        _ => menu_step(ev),
    };
    let (Some(delta), Some(menu)) = (step, v.message_menu) else {
        return false;
    };
    let Some(m) = v.own_message(menu.message) else {
        return false;
    };
    let keys: Vec<String> = v
        .message_menu_items(menu, m)
        .into_iter()
        .map(str::to_owned)
        .collect();
    focus_step(tx, &keys, delta);
    true
}

fn press<S: HasViewState>(id: MessageId, key: &'static str) -> impl Fn(&mut S, &mut Tx) + 'static {
    move |s: &mut S, tx: &mut Tx| {
        let v = s.view_state_mut();
        let Some(m) = v.own_message(id).cloned() else {
            v.drop_message_menu();
            return;
        };
        if key == REMIND {
            v.message_menu = Some(MessageMenuState {
                message: id,
                picks_reminder_time: true,
            });
            tx.focus_when_shown(REMINDER_TIMES[0].0, tx.focus_visible());
            return;
        }
        close_menu(v, tx);
        match key {
            ADD_REACTION => react_to(v, id, tx),
            FORWARD => forward::open(v, &m, tx),
            MARK_UNREAD => {
                v.start_new_messages_at(Some(id));
                v.pending_actions.push(UiAction::MarkUnreadFrom(id));
            }
            COPY_LINK => tx.copy(v.message_link(&m)),
            COPY_TEXT => tx.copy(m.body.plain_text()),
            TOGGLE_STAR => v.pending_actions.push(UiAction::ToggleStar(id)),
            FOLLOW_TOPIC => {
                let policy = if v.follows_topic(&m.conversation) {
                    VisibilityPolicy::None
                } else {
                    VisibilityPolicy::Followed
                };
                if let ConversationKey::ChannelTopic { channel_id, topic } = m.conversation {
                    v.pending_actions.push(UiAction::SetTopicVisibility {
                        channel_id,
                        topic,
                        policy,
                    });
                }
            }
            _ => {
                if let Some(emoji) = quick_emoji(key) {
                    let entry = EmojiEntry::Unicode(*emoji);
                    v.pending_actions.push(UiAction::ToggleReaction {
                        message_id: id,
                        emoji_name: entry.name().to_owned(),
                        emoji_code: entry.emoji_code().to_owned(),
                        reaction_type: entry.reaction_type().to_owned(),
                    });
                } else if let Some((_, time)) = REMINDER_TIMES.iter().find(|(k, _)| *k == key) {
                    let deliver_at = time.at(v.now_secs(), v.timestamp_tz);
                    v.pending_actions.push(UiAction::CreateReminder {
                        message_id: id,
                        deliver_at,
                    });
                }
            }
        }
    }
}

fn item_text(v: &PiluzViewState, m: &MessageRow, key: &str) -> String {
    let tr = v.tr();
    match key {
        FORWARD => t!(tr, "message.forward").to_owned(),
        MARK_UNREAD => t!(tr, "message.mark_unread").to_owned(),
        REMIND => t!(tr, "message.remind").to_owned(),
        FOLLOW_TOPIC if v.follows_topic(&m.conversation) => {
            t!(tr, "message.unfollow_topic").to_owned()
        }
        FOLLOW_TOPIC => t!(tr, "message.follow_topic").to_owned(),
        COPY_LINK => t!(tr, "message.copy_link").to_owned(),
        COPY_TEXT => t!(tr, "message.copy_label").to_owned(),
        TOGGLE_STAR if m.starred => t!(tr, "message.unstar").to_owned(),
        TOGGLE_STAR => t!(tr, "message.star").to_owned(),
        _ => {
            let Some((_, time)) = REMINDER_TIMES.iter().find(|(k, _)| *k == key) else {
                return String::new();
            };
            let (now, tz) = (v.now_secs(), v.timestamp_tz);
            let at = time.at(now, tz);
            match time {
                ReminderTime::InHours(hours) => {
                    t!(tr, "message.remind_hours", count = hours.unsigned_abs())
                }
                ReminderTime::Tomorrow => {
                    let time = tr.date_time(at.saturating_mul(1000), DateSkeleton::Jm, tz);
                    t!(tr, "message.remind_tomorrow", time = time)
                }
                ReminderTime::NextMonday => format_message_time(tr, at, now, tz),
            }
        }
    }
}

const REACTION_SIZE: (f32, f32) = (34.0, 32.0);

fn reaction_button<S: HasViewState>(p: &Palette, id: MessageId, key: &'static str) -> Option<El> {
    let emoji = quick_emoji(key)?;
    Some(
        el().key(key)
            .role("menuitem")
            .focusable(true)
            .label(emoji.name)
            .help(format!(":{}:", emoji.name))
            .size(REACTION_SIZE.0, REACTION_SIZE.1)
            .radius(6.0)
            .center()
            .hover(p.raised)
            .focus_ring(2.0, -2.0, p.accent)
            .on_press(press::<S>(id, key))
            .child(
                text(emoji.glyph)
                    .key("glyph")
                    .font(HEADING)
                    .color(p.text)
                    .a11y_hidden(),
            ),
    )
}

fn separator(p: &Palette, before: &str) -> El {
    el().key(format!("before-{before}"))
        .w_full()
        .h(1.0)
        .my(4.0)
        .shrink_by(0.0)
        .fill(p.hairline)
        .a11y_hidden()
}

pub(crate) fn message_menu<S: HasViewState>(p: &Palette, v: &PiluzViewState) -> Option<El> {
    let menu = v.message_menu?;
    let id = menu.message;
    let m = v.own_message(id)?;
    let tr = v.tr();
    let items = v.message_menu_items(menu, m);
    let reactions = (!menu.picks_reminder_time).then(|| {
        let add = t!(tr, "message.react");
        let react: &'static Icon = &REACT;
        row()
            .key("quick-reactions")
            .role("group")
            .label(add)
            .w_full()
            .shrink_by(0.0)
            .justify_between()
            .children(
                QUICK_REACTIONS
                    .iter()
                    .filter_map(|(key, _)| reaction_button::<S>(p, id, key)),
            )
            .child(
                icon_button(
                    p,
                    ADD_REACTION,
                    add,
                    add,
                    react,
                    p.text_muted,
                    REACTION_SIZE,
                )
                .role("menuitem")
                .focusable(true)
                .radius(6.0)
                .hover(p.raised)
                .focus_ring(2.0, -2.0, p.accent)
                .on_press(press::<S>(id, ADD_REACTION)),
            )
    });
    let mut rows = Vec::new();
    for key in items {
        if key == ADD_REACTION || quick_emoji(key).is_some() {
            continue;
        }
        if matches!(key, FORWARD | COPY_LINK | TOGGLE_STAR) {
            rows.push(separator(p, key));
        }
        let shown = item_text(v, m, key);
        let item = menu_text_item(p, key, &shown, shown.clone(), p.text);
        rows.push(item.on_press(press::<S>(id, key)));
    }
    let label = if menu.picks_reminder_time {
        t!(tr, "message.remind")
    } else {
        t!(tr, "message.more_actions")
    };
    Some(
        col()
            .key("message-menu")
            .role("menu")
            .label(label)
            .modal_tx(true, |s: &mut S, tx: &mut Tx| {
                close_menu(s.view_state_mut(), tx);
            })
            .key_layer(menu_key::<S>)
            .w(260.0)
            .padding(6.0)
            .gap(2.0)
            .radius(8.0)
            .fill(p.sidebar)
            .border(1.0, p.hairline)
            .children(reactions)
            .children(rows)
            .anchored_fit(menu_button_key(id), Side::Bottom, Align::End, 4.0),
    )
}
