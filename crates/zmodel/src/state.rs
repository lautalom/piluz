//! Application and per-Account state.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;

use serde::{Deserialize, Serialize};
use zapi::{DisplayRecipient, MessageDto, RegisterResponse};
use zrender::RenderDoc;

use crate::{
    AccountId, ChannelId, ConversationKey, DraftKey, DraftText, MessageId, SendState,
    UnreadTracker, UserId, WidgetView, replay_submessages,
};

/// Messages kept in memory for the open Conversation. Older ones stay in `zstore`.
pub const MESSAGE_WINDOW_CAPACITY: usize = 400;

/// Connection status of one Account's event queue, shown in the status bar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConnectionState {
    /// No connection attempt yet, or the network is down. Cached data is shown.
    #[default]
    Offline,
    Connecting,
    Connected,
    /// Waiting before the next reconnect attempt.
    Backoff {
        attempt: u32,
        retry_in_ms: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserSummary {
    pub id: UserId,
    pub full_name: String,
    pub is_bot: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelSummary {
    pub id: ChannelId,
    pub name: String,
    pub subscribed: bool,
    pub muted: bool,
    pub pinned: bool,
    pub color: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TopicSummary {
    pub name: String,
    pub max_message_id: MessageId,
}

/// One Direct Message Conversation in the sidebar list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DmSummary {
    pub key: ConversationKey,
    pub max_message_id: MessageId,
}

/// A message prepared for display. `Debug` omits the body and sender name.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageView {
    pub id: MessageId,
    pub sender_id: UserId,
    pub sender_name: String,
    pub timestamp: i64,
    pub conversation: ConversationKey,
    pub body: RenderDoc,
    pub flags: Vec<String>,
    /// Poll or todo state replayed from the message's submessages.
    pub widget: Option<WidgetView>,
}

impl fmt::Debug for MessageView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MessageView")
            .field("id", &self.id)
            .field("sender_id", &self.sender_id)
            .field("timestamp", &self.timestamp)
            .field("blocks", &self.body.blocks.len())
            .field("has_widget", &self.widget.is_some())
            .finish_non_exhaustive()
    }
}

impl MessageView {
    /// Builds a view, rendering the HTML body against `realm_url`. Returns `None` when the
    /// message's Conversation cannot be determined.
    pub fn from_dto(dto: &MessageDto, realm_url: &str) -> Option<Self> {
        Some(Self {
            id: MessageId(dto.id),
            sender_id: UserId(dto.sender_id),
            sender_name: dto.sender_full_name.clone(),
            timestamp: dto.timestamp,
            conversation: conversation_of(dto)?,
            body: zrender::parse_zulip_html(&dto.content, realm_url),
            flags: dto.flags.clone(),
            widget: replay_submessages(&dto.submessages),
        })
    }
}

/// The Conversation a message belongs to.
pub fn conversation_of(dto: &MessageDto) -> Option<ConversationKey> {
    if dto.is_channel_message() {
        return dto
            .stream_id
            .map(|id| ConversationKey::channel_topic(ChannelId(id), dto.subject.clone()));
    }
    match &dto.display_recipient {
        DisplayRecipient::Users(users) => Some(ConversationKey::direct_message(
            users.iter().map(|u| UserId(u.id)),
        )),
        DisplayRecipient::Channel(_) => None,
    }
}

/// Bounded, ID-ordered messages for one Conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageWindow {
    pub conversation: Option<ConversationKey>,
    messages: VecDeque<MessageView>,
    capacity: usize,
}

impl Default for MessageWindow {
    fn default() -> Self {
        Self::with_capacity(MESSAGE_WINDOW_CAPACITY)
    }
}

impl MessageWindow {
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            conversation: None,
            messages: VecDeque::new(),
            capacity: capacity.max(1),
        }
    }

    /// Clears the window and points it at `conversation`.
    pub fn reset(&mut self, conversation: Option<ConversationKey>) {
        self.conversation = conversation;
        self.messages.clear();
    }

    /// Inserts or replaces a message of this window's Conversation, keeping ID order and
    /// dropping the oldest messages past capacity. Messages from other Conversations are
    /// ignored.
    pub fn upsert(&mut self, view: MessageView) {
        if self.conversation.as_ref() != Some(&view.conversation) {
            return;
        }
        match self.messages.binary_search_by_key(&view.id, |m| m.id) {
            Ok(i) => self.messages[i] = view,
            Err(i) => self.messages.insert(i, view),
        }
        while self.messages.len() > self.capacity {
            self.messages.pop_front();
        }
    }

    pub fn remove(&mut self, id: MessageId) {
        if let Ok(i) = self.messages.binary_search_by_key(&id, |m| m.id) {
            self.messages.remove(i);
        }
    }

    pub fn contains(&self, id: MessageId) -> bool {
        self.messages.binary_search_by_key(&id, |m| m.id).is_ok()
    }

    pub fn get_mut(&mut self, id: MessageId) -> Option<&mut MessageView> {
        let i = self.messages.binary_search_by_key(&id, |m| m.id).ok()?;
        self.messages.get_mut(i)
    }

    pub fn iter(&self) -> impl Iterator<Item = &MessageView> {
        self.messages.iter()
    }

    pub fn len(&self) -> usize {
        self.messages.len()
    }

    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }
}

/// Everything the client knows about one Account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountState {
    pub id: AccountId,
    /// Canonical Organization URL.
    pub realm_url: String,
    pub realm_name: String,
    pub user_id: Option<UserId>,
    pub feature_level: u32,
    pub connection: ConnectionState,
    pub last_event_id: Option<i64>,
    pub users: BTreeMap<UserId, UserSummary>,
    pub channels: BTreeMap<ChannelId, ChannelSummary>,
    /// Known Topics per Channel, most recent first.
    pub topics: BTreeMap<ChannelId, Vec<TopicSummary>>,
    /// Direct Message Conversations, most recent first.
    pub dm_conversations: Vec<DmSummary>,
    pub unread: UnreadTracker,
    pub active_conversation: Option<ConversationKey>,
    pub messages: MessageWindow,
    pub drafts: BTreeMap<DraftKey, DraftText>,
    pub send_state: SendState,
}

impl AccountState {
    pub fn new(id: AccountId, realm_url: impl Into<String>) -> Self {
        Self {
            id,
            realm_url: realm_url.into(),
            realm_name: String::new(),
            user_id: None,
            feature_level: 0,
            connection: ConnectionState::Offline,
            last_event_id: None,
            users: BTreeMap::new(),
            channels: BTreeMap::new(),
            topics: BTreeMap::new(),
            dm_conversations: Vec::new(),
            unread: UnreadTracker::new(),
            active_conversation: None,
            messages: MessageWindow::default(),
            drafts: BTreeMap::new(),
            send_state: SendState::Idle,
        }
    }

    /// Replaces queue-derived state with a fresh `/register` snapshot.
    pub fn apply_register(&mut self, reg: &RegisterResponse) {
        self.feature_level = reg.zulip_feature_level;
        self.last_event_id = Some(reg.last_event_id);
        if let Some(name) = &reg.realm_name {
            self.realm_name = name.clone();
        }
        if let Some(id) = reg.user_id {
            self.user_id = Some(UserId(id));
        }
        if let Some(users) = &reg.realm_users {
            self.users = users
                .iter()
                .map(|u| {
                    let id = UserId(u.user_id);
                    (
                        id,
                        UserSummary {
                            id,
                            full_name: u.full_name.clone(),
                            is_bot: u.is_bot,
                        },
                    )
                })
                .collect();
        }
        let mut unread = UnreadTracker::new();
        if let Some(subs) = &reg.subscriptions {
            self.channels = subs
                .iter()
                .map(|s| {
                    let id = ChannelId(s.stream_id);
                    unread.set_channel_muted(id, s.is_muted);
                    (
                        id,
                        ChannelSummary {
                            id,
                            name: s.name.clone(),
                            subscribed: true,
                            muted: s.is_muted,
                            pinned: s.pin_to_top,
                            color: s.color.clone(),
                        },
                    )
                })
                .collect();
        } else {
            for ch in self.channels.values() {
                unread.set_channel_muted(ch.id, ch.muted);
            }
        }
        for t in reg.user_topics.iter().flatten() {
            if let Ok(policy) = crate::VisibilityPolicy::try_from(t.visibility_policy) {
                unread.set_topic_policy(ChannelId(t.stream_id), &t.topic_name, policy);
            }
        }
        if let Some(snapshot) = &reg.unread_msgs {
            unread.load_snapshot(snapshot, self.user_id);
        }
        self.unread = unread;
        self.load_dm_conversations(reg);
        self.connection = ConnectionState::Connected;
    }

    /// Rebuilds the Direct Message list from `recent_private_conversations`, then adds any
    /// Conversation with unread messages that the list lacks.
    fn load_dm_conversations(&mut self, reg: &RegisterResponse) {
        let me = self.user_id;
        if let Some(recent) = &reg.recent_private_conversations {
            self.dm_conversations.clear();
            for dm in recent {
                let users = dm.user_ids.iter().copied().map(UserId).chain(me);
                self.note_dm(
                    ConversationKey::direct_message(users),
                    MessageId(dm.max_message_id),
                );
            }
        }
        let Some(snapshot) = &reg.unread_msgs else {
            return;
        };
        let max_id = |ids: &[u64]| ids.iter().copied().max().map(MessageId);
        let mut unread: Vec<(ConversationKey, MessageId)> = Vec::new();
        for pm in &snapshot.pms {
            let users = me.into_iter().chain([UserId(pm.other_user_id)]);
            if let Some(id) = max_id(&pm.unread_message_ids) {
                unread.push((ConversationKey::direct_message(users), id));
            }
        }
        for group in &snapshot.huddles {
            let users = group
                .user_ids_string
                .split(',')
                .filter_map(|s| s.trim().parse().ok())
                .map(UserId)
                .chain(me);
            if let Some(id) = max_id(&group.unread_message_ids) {
                unread.push((ConversationKey::direct_message(users), id));
            }
        }
        for (key, id) in unread {
            if !self.dm_conversations.iter().any(|d| d.key == key) {
                self.note_dm(key, id);
            }
        }
    }

    /// Records that the Direct Message Conversation `key` saw message `max_message_id`,
    /// keeping the list sorted most recent first.
    pub fn note_dm(&mut self, key: ConversationKey, max_message_id: MessageId) {
        if !matches!(&key, ConversationKey::DirectMessage(users) if !users.is_empty()) {
            return;
        }
        match self.dm_conversations.iter_mut().find(|d| d.key == key) {
            Some(summary) => summary.max_message_id = summary.max_message_id.max(max_message_id),
            None => self.dm_conversations.push(DmSummary {
                key,
                max_message_id,
            }),
        }
        self.dm_conversations
            .sort_by_key(|d| std::cmp::Reverse(d.max_message_id));
    }

    /// Records the highest message ID seen in `conversation`, as a Topic or a Direct
    /// Message entry.
    pub fn note_conversation(&mut self, conversation: &ConversationKey, id: MessageId) {
        match conversation {
            ConversationKey::ChannelTopic { channel_id, topic } => {
                self.note_topic(*channel_id, topic, id);
            }
            ConversationKey::DirectMessage(_) => self.note_dm(conversation.clone(), id),
        }
    }

    /// Replaces the Topic list of `channel` with a server snapshot, most recent first.
    pub fn apply_topics(&mut self, channel: ChannelId, mut topics: Vec<TopicSummary>) {
        topics.sort_by_key(|t| std::cmp::Reverse(t.max_message_id));
        self.topics.insert(channel, topics);
    }

    /// Fills the open window with messages loaded from the local cache. Messages already in
    /// the window are newer (live events or a server fetch) and are kept as they are.
    pub fn apply_cached_messages(
        &mut self,
        conversation: &ConversationKey,
        messages: Vec<MessageView>,
    ) {
        let Some(max_id) = messages
            .iter()
            .filter(|m| &m.conversation == conversation)
            .map(|m| m.id)
            .max()
        else {
            return;
        };
        if self.messages.conversation.as_ref() == Some(conversation) {
            for view in messages {
                if !self.messages.contains(view.id) {
                    self.messages.upsert(view);
                }
            }
        }
        self.note_conversation(conversation, max_id);
    }

    /// Records that `topic` in `channel` saw message `id`.
    pub fn note_topic(&mut self, channel: ChannelId, topic: &str, id: MessageId) {
        let topics = self.topics.entry(channel).or_default();
        if let Some(pos) = topics.iter().position(|t| t.name == topic) {
            let mut summary = topics.remove(pos);
            summary.max_message_id = summary.max_message_id.max(id);
            topics.insert(0, summary);
        } else {
            topics.insert(
                0,
                TopicSummary {
                    name: topic.to_owned(),
                    max_message_id: id,
                },
            );
        }
        topics.sort_by_key(|t| std::cmp::Reverse(t.max_message_id));
    }
}

/// The whole client state: every Account plus which one is in front.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppState {
    pub accounts: Vec<AccountState>,
    pub active_account: Option<AccountId>,
    /// Last time reported by [`crate::ModelInput::Tick`], in milliseconds. The model never
    /// reads a clock itself.
    pub now_ms: u64,
}

impl AppState {
    pub fn account(&self, id: &AccountId) -> Option<&AccountState> {
        self.accounts.iter().find(|a| &a.id == id)
    }

    pub fn account_mut(&mut self, id: &AccountId) -> Option<&mut AccountState> {
        self.accounts.iter_mut().find(|a| &a.id == id)
    }

    pub fn active(&self) -> Option<&AccountState> {
        self.active_account.as_ref().and_then(|id| self.account(id))
    }

    pub fn total_unread(&self) -> usize {
        self.accounts
            .iter()
            .map(|a| a.unread.total_unread_count())
            .sum()
    }
}
