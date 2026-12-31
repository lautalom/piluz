//! The first message of each Topic of the Channel in [`ActiveView::Channel`].
//!
//! Zulip lists the Topics of a Channel without their first messages, and `GET /messages` finds them
//! one Topic at a time. So only the Topics on screen are asked for, a few at once: a server with the
//! default rate limit answers about 200 requests a minute.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use zapi::{Anchor, GetMessagesQuery, MessageDto};

use crate::pages::LiveChange;
use crate::reduce::{Effect, SidebarChange, narrow_for, persist_sidebar, replay_over};
use crate::rpc::AccountRequest;
use crate::state::{AccountState, ActiveView};
use crate::{ChannelId, ConnectionState, ConversationKey, MessageId, MessageView};

/// How many first messages are asked for at once.
const MAX_IN_FLIGHT: usize = 4;

/// What is known about the first message of a Topic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopicStart<'a> {
    /// Not asked for yet, or on its way.
    Unknown,
    Message(&'a MessageView),
    /// The server has no message in this Topic.
    Empty,
    /// The last fetch failed. [`crate::UiAction::RetryFailedFetches`] asks again.
    Failed,
}

#[derive(Clone, PartialEq, Eq)]
struct Found {
    /// `None` when the Topic has no messages.
    message: Option<MessageView>,
    /// Events were missed since, so it is asked for again when it is on screen.
    stale: bool,
}

/// The first messages of the Topics of one Channel. They stay while the user reads a Topic, so that
/// going back to the Channel asks for nothing again. Topics are kept by lowercased name, as the
/// server takes names that differ in case only for the same Topic. `Debug` prints counts.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct TopicStarts {
    channel: Option<ChannelId>,
    found: BTreeMap<String, Found>,
    /// Topics on screen that are not asked for yet, the next one last, named as in the list.
    wanted: Vec<String>,
    /// Topics on their way.
    asked: BTreeSet<String>,
    failed: BTreeSet<String>,
}

impl fmt::Debug for TopicStarts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TopicStarts")
            .field("channel", &self.channel)
            .field("found", &self.found.len())
            .field("wanted", &self.wanted.len())
            .field("asked", &self.asked.len())
            .field("failed", &self.failed.len())
            .finish()
    }
}

impl TopicStarts {
    pub fn get(&self, channel: ChannelId, topic: &str) -> TopicStart<'_> {
        if self.channel != Some(channel) {
            return TopicStart::Unknown;
        }
        let topic = topic.to_lowercase();
        match self.found.get(&topic) {
            Some(Found {
                message: Some(message),
                ..
            }) => TopicStart::Message(message),
            Some(_) => TopicStart::Empty,
            None if self.failed.contains(&topic) => TopicStart::Failed,
            None => TopicStart::Unknown,
        }
    }

    /// Records `message` as the first of `topic`, or that the Topic has none.
    pub fn set(&mut self, channel: ChannelId, topic: &str, message: Option<MessageView>) {
        if self.channel != Some(channel) {
            self.show(channel);
        }
        let found = Found {
            message,
            stale: false,
        };
        self.found.insert(topic.to_lowercase(), found);
    }

    /// Whether `topic` has to be asked for once it is on screen.
    pub fn needs_fetch(&self, channel: ChannelId, topic: &str) -> bool {
        let topic = topic.to_lowercase();
        self.channel == Some(channel)
            && self.lacks(&topic)
            && !self.wanted.iter().any(|w| w.to_lowercase() == topic)
    }

    fn lacks(&self, topic: &str) -> bool {
        self.found.get(topic).is_none_or(|found| found.stale)
            && !self.asked.contains(topic)
            && !self.failed.contains(topic)
    }

    pub(crate) fn messages_mut(&mut self) -> impl Iterator<Item = &mut MessageView> {
        self.found.values_mut().filter_map(|f| f.message.as_mut())
    }

    pub(crate) fn message(&self, id: MessageId) -> Option<&MessageView> {
        let mut messages = self.found.values().filter_map(|f| f.message.as_ref());
        messages.find(|m| m.id == id)
    }

    /// Keeps the messages of `channel` only, and lets those that failed be asked for again.
    fn show(&mut self, channel: ChannelId) {
        if self.channel == Some(channel) {
            self.wanted.clear();
            self.failed.clear();
        } else {
            *self = Self {
                channel: Some(channel),
                ..Self::default()
            };
        }
    }

    pub(crate) fn clear_failed(&mut self) {
        self.failed.clear();
    }

    /// The supervisor dropped its fetches with the old event queue. When events were missed too,
    /// what is here is shown until it has been asked for again.
    pub(crate) fn queue_replaced(&mut self, events_missed: bool) {
        self.wanted.clear();
        self.asked.clear();
        self.failed.clear();
        if events_missed {
            for found in self.found.values_mut() {
                found.stale = true;
            }
        }
    }

    /// `ids` were deleted or moved away, so another message is the first one now.
    pub(crate) fn forget_messages(&mut self, ids: &[MessageId]) {
        self.found
            .retain(|_, f| f.message.as_ref().is_none_or(|m| !ids.contains(&m.id)));
    }

    /// `oldest` is in `conversation` now. The first message of that Topic can be another one after
    /// that.
    pub(crate) fn note_message_in(&mut self, conversation: &ConversationKey, oldest: MessageId) {
        let ConversationKey::ChannelTopic { channel_id, topic } = conversation else {
            return;
        };
        if self.channel != Some(*channel_id) {
            return;
        }
        let topic = topic.to_lowercase();
        let is_first = self
            .found
            .get(&topic)
            .is_some_and(|f| f.message.as_ref().is_none_or(|m| oldest < m.id));
        if is_first {
            self.found.remove(&topic);
        }
    }
}

/// Opens [`ActiveView::Channel`] for `channel`. The view asks for what it shows with
/// [`crate::UiAction::LoadTopicStarts`].
pub(crate) fn open(acct: &mut AccountState, channel: ChannelId) {
    acct.topic_starts.show(channel);
}

/// Asks for the first messages of `topics`, which are on screen, in place of those of Topics that
/// were scrolled past before their turn came.
pub(crate) fn want(
    acct: &mut AccountState,
    channel: ChannelId,
    topics: Vec<String>,
    fx: &mut Vec<Effect>,
) {
    let on_screen = acct.active_view == Some(ActiveView::Channel(channel))
        && acct.topic_starts.channel == Some(channel);
    if !on_screen || acct.connection != ConnectionState::Connected {
        return;
    }
    let mut wanted: Vec<String> = Vec::new();
    for topic in topics.into_iter().rev() {
        if acct.topic_starts.lacks(&topic.to_lowercase()) && !wanted.contains(&topic) {
            wanted.push(topic);
        }
    }
    acct.topic_starts.wanted = wanted;
    fetch_next(acct, fx);
}

/// Asks for the next Topics while fewer than [`MAX_IN_FLIGHT`] are on their way.
fn fetch_next(acct: &mut AccountState, fx: &mut Vec<Effect>) {
    let Some(channel_id) = acct.topic_starts.channel else {
        return;
    };
    if acct.active_view != Some(ActiveView::Channel(channel_id)) {
        acct.topic_starts.wanted.clear();
        return;
    }
    while acct.topic_starts.asked.len() < MAX_IN_FLIGHT
        && let Some(topic) = acct.topic_starts.wanted.pop()
    {
        let conversation = ConversationKey::channel_topic(channel_id, topic.clone());
        let mut query = GetMessagesQuery::newest(narrow_for(acct, &conversation), 0);
        query.anchor = Anchor::Oldest;
        query.num_after = 1;
        query.allow_empty_topic_name = acct.feature_level >= 334;
        if !acct.topic_starts.asked.insert(topic.to_lowercase()) {
            continue;
        }
        acct.page_fetches.begin_topic_start(channel_id, &topic);
        fx.push(Effect::Request {
            account: acct.id.clone(),
            request: AccountRequest::FetchTopicStart {
                channel_id,
                topic,
                query,
            },
        });
    }
}

pub(crate) fn loaded(
    acct: &mut AccountState,
    channel: ChannelId,
    topic: &str,
    mut messages: Vec<MessageDto>,
    fx: &mut Vec<Effect>,
) {
    let changes: Vec<LiveChange> = acct.page_fetches.finish_topic_start(channel, topic);
    let name = topic.to_lowercase();
    if acct.topic_starts.channel != Some(channel) || !acct.topic_starts.asked.remove(&name) {
        return;
    }
    let was_empty = messages.is_empty();
    replay_over(acct, &changes, &mut messages);
    let mut learned = false;
    for dto in &messages {
        learned |= acct.learn_names_from_message(dto);
    }
    if learned {
        persist_sidebar(acct, SidebarChange::RequestSnapshot, fx);
    }
    let first = messages
        .iter()
        .filter_map(|dto| MessageView::from_dto(dto, &acct.realm_url))
        .filter(|view| is_in(view, channel, &name))
        .min_by_key(|view| view.id);
    let starts = &mut acct.topic_starts;
    if first.is_some() || was_empty {
        starts.set(channel, topic, first);
    } else {
        // It was deleted or moved while it was on its way, so another one is the first.
        starts.found.remove(&name);
    }
    fetch_next(acct, fx);
}

pub(crate) fn failed(
    acct: &mut AccountState,
    channel: ChannelId,
    topic: &str,
    fx: &mut Vec<Effect>,
) {
    acct.page_fetches.fail_topic_start(channel, topic);
    let name = topic.to_lowercase();
    if acct.topic_starts.channel == Some(channel) && acct.topic_starts.asked.remove(&name) {
        acct.topic_starts.failed.insert(name);
        fetch_next(acct, fx);
    }
}

fn is_in(view: &MessageView, channel: ChannelId, lowercased_topic: &str) -> bool {
    matches!(
        &view.conversation,
        ConversationKey::ChannelTopic { channel_id, topic }
            if *channel_id == channel && topic.to_lowercase() == lowercased_topic
    )
}
