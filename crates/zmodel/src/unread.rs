//! Unread counts with Zulip's mute, unmute, and follow precedence (docs/ground-truth.md §2.6).

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use zapi::UnreadMsgsDto;

use crate::{ChannelId, ConversationKey, MessageId, UserId, VisibilityPolicy};

/// Topic names group case-insensitively on the server, so they are keyed lowercased.
fn topic_key(topic: &str) -> String {
    topic.to_lowercase()
}

/// One unread Conversation for the Inbox view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxEntry {
    /// Channel Topics carry the name as last seen on an unread message.
    pub conversation: ConversationKey,
    pub unread_count: usize,
    /// A direct or group mention of the user among the unread messages.
    pub has_mention: bool,
    /// A channel or topic wildcard mention among the unread messages.
    pub has_wildcard_mention: bool,
    pub muted: bool,
    pub latest_unread_id: MessageId,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Location {
    Channel(ChannelId, String),
    Direct(Vec<UserId>),
}

/// An unread message marked read here before the server confirmed it, with what is needed to
/// make it unread again.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingRead {
    conversation: ConversationKey,
    mentioned: bool,
    wildcard_mentioned: bool,
}

/// Tracks unread message IDs per Conversation plus the Channel mute and Topic visibility
/// state needed to decide which of them count.
///
/// A Channel message is muted by these rules, applied in order:
///
/// 1. Channel muted and Topic policy unmuted or followed: not muted.
/// 2. Channel muted otherwise: muted.
/// 3. Channel not muted and Topic policy muted: muted.
/// 4. Otherwise: not muted.
///
/// Direct Messages are never muted here; the server never marks messages from muted users
/// unread.
#[derive(Debug, Clone, Default)]
pub struct UnreadTracker {
    muted_channels: BTreeSet<ChannelId>,
    /// Channels whose unread messages are kept but left out of every count, mention list, and
    /// Inbox entry until they are unarchived.
    archived_channels: BTreeSet<ChannelId>,
    topic_policies: BTreeMap<ChannelId, BTreeMap<String, VisibilityPolicy>>,
    channel_unreads: BTreeMap<(ChannelId, String), BTreeSet<MessageId>>,
    dm_unreads: BTreeMap<Vec<UserId>, BTreeSet<MessageId>>,
    mentions: BTreeSet<MessageId>,
    wildcard_mentions: BTreeSet<MessageId>,
    interned: Vec<Location>,
    loc_ids: BTreeMap<Location, u32>,
    locations: BTreeMap<MessageId, u32>,
    /// Each Topic's name as spelled on its highest unread message ID seen so far, keyed like
    /// `channel_unreads`. Kept only while the Topic has unread messages.
    topic_names: BTreeMap<(ChannelId, String), (MessageId, String)>,
    /// Reads waiting for the server. Any later news about a message ends its wait.
    pending_reads: BTreeMap<MessageId, PendingRead>,
}

impl PartialEq for UnreadTracker {
    fn eq(&self, other: &Self) -> bool {
        self.muted_channels == other.muted_channels
            && self.archived_channels == other.archived_channels
            && self.topic_policies == other.topic_policies
            && self.channel_unreads == other.channel_unreads
            && self.dm_unreads == other.dm_unreads
            && self.mentions == other.mentions
            && self.wildcard_mentions == other.wildcard_mentions
            && self.topic_names == other.topic_names
            && self.pending_reads == other.pending_reads
    }
}

impl Eq for UnreadTracker {}

impl UnreadTracker {
    pub fn new() -> Self {
        Self::default()
    }

    fn intern(&mut self, loc: Location) -> u32 {
        if let Some(&slot) = self.loc_ids.get(&loc) {
            return slot;
        }
        let Ok(slot) = u32::try_from(self.interned.len()) else {
            panic!("unread location interner overflowed u32");
        };
        self.interned.push(loc.clone());
        self.loc_ids.insert(loc, slot);
        slot
    }

    fn location_entry(&self, id: MessageId) -> Option<&Location> {
        let &slot = self.locations.get(&id)?;
        self.interned.get(slot as usize)
    }

    /// Replaces all unread state with the `/register` snapshot. `self_id` completes
    /// one-to-one Direct Message keys, which the server reports by the other user only.
    pub fn load_snapshot(&mut self, dto: &UnreadMsgsDto, self_id: Option<UserId>) {
        self.mark_all_read();
        for s in &dto.streams {
            if s.unread_message_ids.is_empty() {
                continue;
            }
            let channel = ChannelId(s.stream_id);
            let key = topic_key(&s.topic);
            let slot = self.intern(Location::Channel(channel, key.clone()));
            let set = self
                .channel_unreads
                .entry((channel, key.clone()))
                .or_default();
            let mut max_id = self
                .topic_names
                .get(&(channel, key.clone()))
                .map(|(id, _)| *id);
            for &raw_id in &s.unread_message_ids {
                let id = MessageId(raw_id);
                set.insert(id);
                self.locations.insert(id, slot);
                if max_id.is_none_or(|m| id >= m) {
                    max_id = Some(id);
                }
            }
            if let Some(id) = max_id {
                let entry = self
                    .topic_names
                    .entry((channel, key))
                    .or_insert_with(|| (id, s.topic.clone()));
                if id >= entry.0 {
                    *entry = (id, s.topic.clone());
                }
            }
        }
        for pm in &dto.pms {
            if pm.unread_message_ids.is_empty() {
                continue;
            }
            let users = self_id.into_iter().chain([UserId(pm.other_user_id)]);
            self.insert_dm_unreads(users, &pm.unread_message_ids);
        }
        for group in &dto.huddles {
            if group.unread_message_ids.is_empty() {
                continue;
            }
            let Some(users) = parse_huddle_user_ids(&group.user_ids_string) else {
                continue;
            };
            self.insert_dm_unreads(users.into_iter().chain(self_id), &group.unread_message_ids);
        }
        self.mentions
            .extend(dto.mentions.iter().copied().map(MessageId));
    }

    fn insert_dm_unreads(&mut self, users: impl IntoIterator<Item = UserId>, raw_ids: &[u64]) {
        let ConversationKey::DirectMessage(key) = ConversationKey::direct_message(users) else {
            return;
        };
        let slot = self.intern(Location::Direct(key.clone()));
        let set = self.dm_unreads.entry(key).or_default();
        for &raw_id in raw_ids {
            let id = MessageId(raw_id);
            set.insert(id);
            self.locations.insert(id, slot);
        }
    }

    pub fn set_channel_muted(&mut self, channel: ChannelId, muted: bool) {
        if muted {
            self.muted_channels.insert(channel);
        } else {
            self.muted_channels.remove(&channel);
        }
    }

    pub fn is_channel_muted(&self, channel: ChannelId) -> bool {
        self.muted_channels.contains(&channel)
    }

    /// Leaves the unread messages of an archived Channel out of the counts, or counts them again.
    /// Archiving marks nothing read on the server, so the message IDs are kept.
    pub fn set_channel_archived(&mut self, channel: ChannelId, archived: bool) {
        if archived {
            self.archived_channels.insert(channel);
        } else {
            self.archived_channels.remove(&channel);
        }
    }

    /// Whether unread messages of this Topic count: it is not muted and its Channel is not
    /// archived. `normalized_topic` must already be lowercased.
    fn topic_counts(&self, channel: ChannelId, normalized_topic: &str) -> bool {
        !self.archived_channels.contains(&channel)
            && !self.is_topic_muted_normalized(channel, normalized_topic)
    }

    /// Whether `id` is unread and outside every archived Channel.
    fn is_active(&self, id: MessageId) -> bool {
        match self.location_entry(id) {
            Some(Location::Channel(channel, _)) => !self.archived_channels.contains(channel),
            Some(Location::Direct(_)) => true,
            None => false,
        }
    }

    /// Forgets an unsubscribed Channel: its mute state and its unread messages. The server
    /// leaves unsubscribed Channels out of `unread_msgs`, so a resync would drop them too.
    /// Topic visibility policies are kept, as `/register` still reports them.
    pub fn remove_channel(&mut self, channel: ChannelId) {
        self.muted_channels.remove(&channel);
        let ids = self.channel_all_unread_ids(channel);
        self.mark_read(&ids);
        self.pending_reads.retain(|_, p| {
            !matches!(&p.conversation, ConversationKey::ChannelTopic { channel_id, .. } if *channel_id == channel)
        });
    }

    /// Muted Channels, ascending.
    pub fn muted_channels(&self) -> Vec<ChannelId> {
        self.muted_channels.iter().copied().collect()
    }

    /// Topic visibility policies other than `None`, keyed by Channel and lowercased Topic.
    pub fn topic_policies(&self) -> Vec<(ChannelId, String, VisibilityPolicy)> {
        self.topic_policies
            .iter()
            .flat_map(|(c, topics)| topics.iter().map(move |(t, p)| (*c, t.clone(), *p)))
            .collect()
    }

    pub fn set_topic_policy(&mut self, channel: ChannelId, topic: &str, policy: VisibilityPolicy) {
        let key = topic_key(topic);
        if policy == VisibilityPolicy::None {
            if let Some(topics) = self.topic_policies.get_mut(&channel) {
                topics.remove(&key);
                if topics.is_empty() {
                    self.topic_policies.remove(&channel);
                }
            }
        } else {
            self.topic_policies
                .entry(channel)
                .or_default()
                .insert(key, policy);
        }
    }

    fn topic_policy_normalized(
        &self,
        channel: ChannelId,
        normalized_topic: &str,
    ) -> VisibilityPolicy {
        self.topic_policies
            .get(&channel)
            .and_then(|topics| topics.get(normalized_topic))
            .copied()
            .unwrap_or_default()
    }

    pub fn topic_policy(&self, channel: ChannelId, topic: &str) -> VisibilityPolicy {
        self.topic_policy_normalized(channel, &topic_key(topic))
    }

    fn is_topic_muted_normalized(&self, channel: ChannelId, normalized_topic: &str) -> bool {
        let policy = self.topic_policy_normalized(channel, normalized_topic);
        if self.is_channel_muted(channel) {
            !matches!(
                policy,
                VisibilityPolicy::Unmuted | VisibilityPolicy::Followed
            )
        } else {
            policy == VisibilityPolicy::Muted
        }
    }

    /// Whether messages in this Topic are muted, by the four rules on [`UnreadTracker`].
    pub fn is_topic_muted(&self, channel: ChannelId, topic: &str) -> bool {
        self.is_topic_muted_normalized(channel, &topic_key(topic))
    }

    pub fn add_channel_message(&mut self, id: MessageId, channel: ChannelId, topic: &str) {
        let key = topic_key(topic);
        self.remove(id);
        self.channel_unreads
            .entry((channel, key.clone()))
            .or_default()
            .insert(id);
        let name = self
            .topic_names
            .entry((channel, key.clone()))
            .or_insert_with(|| (id, topic.to_owned()));
        if id >= name.0 {
            *name = (id, topic.to_owned());
        }
        let slot = self.intern(Location::Channel(channel, key));
        self.locations.insert(id, slot);
    }

    /// `users` must be a sorted, deduplicated participant list.
    pub fn add_dm_message(&mut self, id: MessageId, users: &[UserId]) {
        self.remove(id);
        self.dm_unreads
            .entry(users.to_vec())
            .or_default()
            .insert(id);
        let slot = self.intern(Location::Direct(users.to_vec()));
        self.locations.insert(id, slot);
    }

    pub fn add_message(&mut self, id: MessageId, conversation: &ConversationKey) {
        match conversation {
            ConversationKey::ChannelTopic { channel_id, topic } => {
                self.add_channel_message(id, *channel_id, topic)
            }
            ConversationKey::DirectMessage(users) => self.add_dm_message(id, users),
        }
    }

    /// Records a direct or group mention of the user.
    pub fn add_mention(&mut self, id: MessageId) {
        self.mentions.insert(id);
    }

    /// Records a channel or topic wildcard mention; it only counts while unmuted.
    pub fn add_wildcard_mention(&mut self, id: MessageId) {
        self.wildcard_mentions.insert(id);
    }

    /// Sets whether `id` mentions the user directly or by group.
    pub fn set_mention(&mut self, id: MessageId, mentioned: bool) {
        if mentioned {
            self.mentions.insert(id);
        } else {
            self.mentions.remove(&id);
        }
    }

    /// Sets whether `id` holds a channel or topic wildcard mention.
    pub fn set_wildcard_mention(&mut self, id: MessageId, mentioned: bool) {
        if mentioned {
            self.wildcard_mentions.insert(id);
        } else {
            self.wildcard_mentions.remove(&id);
        }
    }

    /// Moves the unread messages among `ids` to `topic` in `channel`, keeping their mention
    /// and wildcard mention marks. IDs that are not unread are skipped.
    pub fn move_channel_messages(&mut self, ids: &[MessageId], channel: ChannelId, topic: &str) {
        for &id in ids {
            if let Some(pending) = self.pending_reads.get_mut(&id) {
                pending.conversation = ConversationKey::channel_topic(channel, topic);
            }
            if !self.is_unread(id) {
                continue;
            }
            let mentioned = self.mentions.contains(&id);
            let wildcard = self.wildcard_mentions.contains(&id);
            self.add_channel_message(id, channel, topic);
            self.set_mention(id, mentioned);
            self.set_wildcard_mention(id, wildcard);
        }
    }

    pub fn mark_read(&mut self, ids: &[MessageId]) {
        for id in ids {
            self.remove(*id);
        }
    }

    /// Marks the unread messages among `ids` read before the server has confirmed it. Settle
    /// each one with [`confirm_read`](Self::confirm_read) or
    /// [`rollback_read`](Self::rollback_read).
    pub fn mark_read_pending(&mut self, ids: &[MessageId]) {
        for &id in ids {
            let Some(conversation) = self.location(id) else {
                continue;
            };
            let pending = PendingRead {
                conversation,
                mentioned: self.mentions.contains(&id),
                wildcard_mentioned: self.wildcard_mentions.contains(&id),
            };
            self.remove(id);
            self.pending_reads.insert(id, pending);
        }
    }

    /// Updates the mention marks that [`rollback_read`](Self::rollback_read) would restore, after
    /// an edit of a message whose read mark is pending.
    pub fn set_pending_mentions(&mut self, id: MessageId, mentioned: bool, wildcard: bool) {
        if let Some(pending) = self.pending_reads.get_mut(&id) {
            pending.mentioned = mentioned;
            pending.wildcard_mentioned = wildcard;
        }
    }

    /// The server accepted a pending read.
    pub fn confirm_read(&mut self, id: MessageId) {
        self.pending_reads.remove(&id);
    }

    /// The server refused a pending read: makes the message unread again, with its mention
    /// marks. Returns false, changing nothing, when an event or a new snapshot has settled the
    /// message since.
    pub fn rollback_read(&mut self, id: MessageId) -> bool {
        let Some(pending) = self.pending_reads.remove(&id) else {
            return false;
        };
        self.add_message(id, &pending.conversation);
        self.set_mention(id, pending.mentioned);
        self.set_wildcard_mention(id, pending.wildcard_mentioned);
        true
    }

    /// The Conversation of an unread message, with the Topic as last spelled.
    fn location(&self, id: MessageId) -> Option<ConversationKey> {
        Some(match self.location_entry(id)? {
            Location::Channel(channel, key) => {
                let name = self.topic_names.get(&(*channel, key.clone()));
                ConversationKey::channel_topic(*channel, name.map_or(key, |(_, n)| n).clone())
            }
            Location::Direct(users) => ConversationKey::DirectMessage(users.clone()),
        })
    }

    pub fn mark_all_read(&mut self) {
        self.channel_unreads.clear();
        self.dm_unreads.clear();
        self.mentions.clear();
        self.wildcard_mentions.clear();
        self.interned.clear();
        self.loc_ids.clear();
        self.locations.clear();
        self.topic_names.clear();
        self.pending_reads.clear();
    }

    fn remove(&mut self, id: MessageId) {
        self.pending_reads.remove(&id);
        self.mentions.remove(&id);
        self.wildcard_mentions.remove(&id);
        let Some(slot) = self.locations.remove(&id) else {
            return;
        };
        let Some(loc) = self.interned.get(slot as usize) else {
            return;
        };
        match loc {
            Location::Channel(channel, topic) => {
                let key = (*channel, topic.clone());
                if let Some(set) = self.channel_unreads.get_mut(&key) {
                    set.remove(&id);
                    if set.is_empty() {
                        self.channel_unreads.remove(&key);
                        self.topic_names.remove(&key);
                    }
                }
            }
            Location::Direct(users) => {
                if let Some(set) = self.dm_unreads.get_mut(users) {
                    set.remove(&id);
                    if set.is_empty() {
                        self.dm_unreads.remove(users);
                    }
                }
            }
        }
    }

    pub fn is_unread(&self, id: MessageId) -> bool {
        self.locations.contains_key(&id)
    }

    /// The Conversation of an unread message. Channel Topics come back lowercased.
    pub fn conversation_of(&self, id: MessageId) -> Option<ConversationKey> {
        Some(match self.location_entry(id)? {
            Location::Channel(c, t) => ConversationKey::channel_topic(*c, t.clone()),
            Location::Direct(users) => ConversationKey::DirectMessage(users.clone()),
        })
    }

    /// Every unread message ID, ascending. Archived Channels are included.
    pub fn unread_message_ids(&self) -> Vec<MessageId> {
        self.locations.keys().copied().collect()
    }

    /// Unread messages that mention the user directly or by group, ascending. Wildcard
    /// mentions are not included.
    pub fn mention_ids(&self) -> Vec<MessageId> {
        self.mentions
            .iter()
            .filter(|id| self.is_active(**id))
            .copied()
            .collect()
    }

    /// Unread IDs in one Conversation, ascending, also when its Channel is archived.
    pub fn unread_ids(&self, conversation: &ConversationKey) -> Vec<MessageId> {
        let set = match conversation {
            ConversationKey::ChannelTopic { channel_id, topic } => {
                self.channel_unreads.get(&(*channel_id, topic_key(topic)))
            }
            ConversationKey::DirectMessage(users) => self.dm_unreads.get(users),
        };
        set.map(|s| s.iter().copied().collect()).unwrap_or_default()
    }

    /// Unread messages in every one-to-one, group, and self Direct Message together. No mute or
    /// archive setting affects them.
    pub fn dm_total_unread_count(&self) -> usize {
        // `add_dm_message` keeps an ID in one Conversation only, so none is counted twice.
        self.dm_unreads.values().map(BTreeSet::len).sum()
    }

    /// Unread messages in one Topic, counted whether or not the Topic is muted. Zero in an
    /// archived Channel.
    pub fn topic_unread_count(&self, channel: ChannelId, topic: &str) -> usize {
        if self.archived_channels.contains(&channel) {
            return 0;
        }
        self.channel_unreads
            .get(&(channel, topic_key(topic)))
            .map_or(0, BTreeSet::len)
    }

    /// Unread messages in a Channel's unmuted Topics. Zero for an archived Channel.
    pub fn channel_unread_count(&self, channel: ChannelId) -> usize {
        self.channel_unreads
            .range((channel, String::new())..)
            .take_while(|((c, _), _)| *c == channel)
            .filter(|((c, topic), _)| self.topic_counts(*c, topic))
            .map(|(_, set)| set.len())
            .sum()
    }

    /// Unread message IDs in a Channel's unmuted Topics, ascending. None for an archived
    /// Channel.
    pub fn channel_unread_ids(&self, channel: ChannelId) -> Vec<MessageId> {
        self.collect_channel_ids(channel, false)
    }

    /// Unread message IDs in every Topic of a Channel, muted, archived or not, ascending. For
    /// marking a whole Channel as read on request.
    pub fn channel_all_unread_ids(&self, channel: ChannelId) -> Vec<MessageId> {
        self.collect_channel_ids(channel, true)
    }

    fn collect_channel_ids(&self, channel: ChannelId, include_muted: bool) -> Vec<MessageId> {
        let mut ids: Vec<MessageId> = self
            .channel_unreads
            .range((channel, String::new())..)
            .take_while(|((c, _), _)| *c == channel)
            .filter(|((c, topic), _)| include_muted || self.topic_counts(*c, topic))
            .flat_map(|(_, set)| set.iter().copied())
            .collect();
        ids.sort_unstable();
        ids
    }

    fn any_mention(&self, ids: &BTreeSet<MessageId>) -> bool {
        ids.iter().any(|id| self.mentions.contains(id))
    }

    fn any_wildcard_mention(&self, ids: &BTreeSet<MessageId>) -> bool {
        ids.iter().any(|id| self.wildcard_mentions.contains(id))
    }

    /// Whether an unread message in this Topic mentions the user directly or by group. False in
    /// an archived Channel.
    pub fn topic_has_mention(&self, channel: ChannelId, topic: &str) -> bool {
        !self.archived_channels.contains(&channel)
            && self
                .channel_unreads
                .get(&(channel, topic_key(topic)))
                .is_some_and(|ids| self.any_mention(ids))
    }

    /// Whether an unread message in this Direct Message Conversation mentions the user
    /// directly or by group. `users` must be sorted and deduplicated.
    pub fn dm_has_mention(&self, users: &[UserId]) -> bool {
        self.dm_unreads
            .get(users)
            .is_some_and(|ids| self.any_mention(ids))
    }

    /// Direct Message Conversations and unmuted Channel Topics with unread messages, newest
    /// unread message first. Archived Channels are left out.
    pub fn inbox_entries(&self) -> Vec<InboxEntry> {
        let entry = |conversation: ConversationKey, ids: &BTreeSet<MessageId>| {
            let latest_unread_id = ids.last().copied()?;
            Some(InboxEntry {
                conversation,
                unread_count: ids.len(),
                has_mention: self.any_mention(ids),
                has_wildcard_mention: self.any_wildcard_mention(ids),
                muted: false,
                latest_unread_id,
            })
        };
        let dms = self
            .dm_unreads
            .iter()
            .filter_map(|(users, ids)| entry(ConversationKey::DirectMessage(users.clone()), ids));
        let topics = self
            .channel_unreads
            .iter()
            .filter(|((c, topic), _)| self.topic_counts(*c, topic))
            .filter_map(|(key, ids)| {
                let name = self.topic_names.get(key).map_or(&key.1, |(_, n)| n);
                entry(ConversationKey::channel_topic(key.0, name.clone()), ids)
            });
        let mut entries: Vec<InboxEntry> = dms.chain(topics).collect();
        entries.sort_by_key(|e| Reverse(e.latest_unread_id));
        entries
    }

    pub fn dm_unread_count(&self, users: &[UserId]) -> usize {
        self.dm_unreads.get(users).map_or(0, BTreeSet::len)
    }

    /// Unread mentions: direct and group mentions always, wildcard mentions only in unmuted
    /// Conversations, and neither in archived Channels.
    pub fn mention_count(&self) -> usize {
        let wildcard = self
            .wildcard_mentions
            .iter()
            .filter(|id| !self.mentions.contains(id))
            .filter(|id| match self.location_entry(**id) {
                Some(Location::Channel(c, t)) => self.topic_counts(*c, t),
                Some(Location::Direct(_)) => true,
                None => false,
            })
            .count();
        let direct = self.mentions.iter().filter(|id| self.is_active(**id));
        direct.count() + wildcard
    }

    /// All unread Direct Messages plus unread Channel messages that are neither muted nor in an
    /// archived Channel. Without archived Channels it matches the server's `unread_msgs.count`.
    pub fn total_unread_count(&self) -> usize {
        let channels: usize = self
            .channel_unreads
            .iter()
            .filter(|((c, topic), _)| self.topic_counts(*c, topic))
            .map(|(_, set)| set.len())
            .sum();
        self.dm_total_unread_count() + channels
    }
}

pub(crate) fn parse_huddle_user_ids(raw: &str) -> Option<Vec<UserId>> {
    let mut users = Vec::new();
    for segment in raw.split(',') {
        let trimmed = segment.trim();
        if trimmed.is_empty() {
            continue;
        }
        users.push(UserId(trimmed.parse().ok()?));
    }
    (!users.is_empty()).then_some(users)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CH: ChannelId = ChannelId(9);

    fn tracker(channel_muted: bool, policy: VisibilityPolicy) -> UnreadTracker {
        let mut t = UnreadTracker::new();
        t.set_channel_muted(CH, channel_muted);
        t.set_topic_policy(CH, "Release", policy);
        t.add_channel_message(MessageId(1), CH, "release");
        t
    }

    #[test]
    fn fifty_thousand_unreads_load_and_count_with_interned_locations() {
        let streams = (0..500_u64)
            .map(|t| zapi::UnreadChannelDto {
                stream_id: (t % 20) + 1,
                topic: format!("Topic-{t}"),
                unread_message_ids: (0..100_u64).map(|i| t * 100 + i + 1).collect(),
            })
            .collect();
        let dto = UnreadMsgsDto {
            streams,
            ..UnreadMsgsDto::default()
        };
        let mut tracker = UnreadTracker::new();
        tracker.set_channel_muted(ChannelId(1), true);
        tracker.set_topic_policy(ChannelId(1), "topic-0", VisibilityPolicy::Unmuted);
        tracker.load_snapshot(&dto, None);
        assert_eq!(tracker.interned.len(), 500);
        assert_eq!(tracker.locations.len(), 50_000);
        // 19 unmuted channels (25 topics each = 475) + 1 unmuted topic in muted channel 1 = 476.
        assert_eq!(tracker.total_unread_count(), 47_600);
        assert_eq!(tracker.channel_unread_count(ChannelId(1)), 100);
    }

    #[test]
    fn rule1_muted_channel_with_unmuted_or_followed_topic_is_unmuted() {
        for policy in [VisibilityPolicy::Unmuted, VisibilityPolicy::Followed] {
            let t = tracker(true, policy);
            assert!(!t.is_topic_muted(CH, "release"), "{policy:?}");
            assert_eq!(t.channel_unread_count(CH), 1);
            assert_eq!(t.total_unread_count(), 1);
        }
    }

    #[test]
    fn rule2_muted_channel_otherwise_is_muted() {
        for policy in [VisibilityPolicy::None, VisibilityPolicy::Muted] {
            let t = tracker(true, policy);
            assert!(t.is_topic_muted(CH, "release"), "{policy:?}");
            assert_eq!(t.channel_unread_count(CH), 0);
            assert_eq!(t.total_unread_count(), 0);
            assert_eq!(t.topic_unread_count(CH, "release"), 1);
        }
    }

    #[test]
    fn rule3_unmuted_channel_with_muted_topic_is_muted() {
        let t = tracker(false, VisibilityPolicy::Muted);
        assert!(t.is_topic_muted(CH, "release"));
        assert_eq!(t.channel_unread_count(CH), 0);
        assert_eq!(t.total_unread_count(), 0);
    }

    #[test]
    fn rule4_otherwise_unmuted() {
        for policy in [
            VisibilityPolicy::None,
            VisibilityPolicy::Unmuted,
            VisibilityPolicy::Followed,
        ] {
            let t = tracker(false, policy);
            assert!(!t.is_topic_muted(CH, "release"), "{policy:?}");
            assert_eq!(t.channel_unread_count(CH), 1);
            assert_eq!(t.total_unread_count(), 1);
        }
    }

    #[test]
    fn wildcard_mentions_respect_muting_but_direct_mentions_do_not() {
        let mut t = tracker(false, VisibilityPolicy::Muted);
        t.add_wildcard_mention(MessageId(1));
        assert_eq!(t.mention_count(), 0);
        t.add_mention(MessageId(1));
        assert_eq!(t.mention_count(), 1);
    }

    #[test]
    fn snapshot_load_and_mark_read() {
        let dto = UnreadMsgsDto {
            count: 4,
            pms: vec![zapi::UnreadDmDto {
                other_user_id: 5,
                unread_message_ids: vec![10],
            }],
            streams: vec![zapi::UnreadChannelDto {
                stream_id: 9,
                topic: "t".to_owned(),
                unread_message_ids: vec![11, 12],
            }],
            huddles: vec![zapi::UnreadGroupDmDto {
                user_ids_string: "1,5,7".to_owned(),
                unread_message_ids: vec![13],
            }],
            mentions: vec![12],
            old_unreads_missing: false,
        };
        let mut t = UnreadTracker::new();
        t.load_snapshot(&dto, Some(UserId(1)));
        assert_eq!(t.total_unread_count(), 4);
        assert_eq!(t.dm_unread_count(&[UserId(1), UserId(5)]), 1);
        assert_eq!(t.dm_unread_count(&[UserId(1), UserId(5), UserId(7)]), 1);
        assert_eq!(t.mention_count(), 1);
        t.mark_read(&[MessageId(12), MessageId(10)]);
        assert_eq!(t.total_unread_count(), 2);
        assert_eq!(t.mention_count(), 0);
        assert_eq!(
            t.unread_ids(&ConversationKey::channel_topic(CH, "T")),
            vec![MessageId(11)]
        );
    }

    #[test]
    fn moving_unread_messages_keeps_mentions() {
        let mut t = UnreadTracker::new();
        t.add_channel_message(MessageId(1), CH, "old");
        t.add_channel_message(MessageId(2), CH, "old");
        t.add_mention(MessageId(1));
        t.add_wildcard_mention(MessageId(2));
        let other = ChannelId(4);
        // 3 is not unread and must stay that way.
        t.move_channel_messages(&[MessageId(1), MessageId(2), MessageId(3)], other, "New");
        assert_eq!(t.topic_unread_count(CH, "old"), 0);
        assert_eq!(
            t.unread_ids(&ConversationKey::channel_topic(other, "new")),
            vec![MessageId(1), MessageId(2)]
        );
        assert!(!t.is_unread(MessageId(3)));
        assert_eq!(t.mention_ids(), vec![MessageId(1)]);
        assert_eq!(t.mention_count(), 2);
    }

    #[test]
    fn channel_unread_ids_skip_muted_topics_unless_asked() {
        let mut t = UnreadTracker::new();
        t.set_topic_policy(CH, "muted", VisibilityPolicy::Muted);
        t.add_channel_message(MessageId(5), CH, "a");
        t.add_channel_message(MessageId(2), CH, "Muted");
        t.add_channel_message(MessageId(3), CH, "b");
        t.add_channel_message(MessageId(1), ChannelId(10), "a");
        assert_eq!(t.channel_unread_ids(CH), vec![MessageId(3), MessageId(5)]);
        assert_eq!(
            t.channel_all_unread_ids(CH),
            vec![MessageId(2), MessageId(3), MessageId(5)]
        );
        t.set_channel_muted(CH, true);
        assert!(t.channel_unread_ids(CH).is_empty());
        assert_eq!(t.channel_all_unread_ids(CH).len(), 3);
        assert_eq!(t.channel_all_unread_ids(ChannelId(10)), vec![MessageId(1)]);
    }

    #[test]
    fn inbox_entries_sort_newest_first_and_flag_mentions() {
        let mut t = UnreadTracker::new();
        let dm = [UserId(1), UserId(5)];
        t.add_dm_message(MessageId(4), &dm);
        t.add_channel_message(MessageId(7), CH, "Release");
        t.add_channel_message(MessageId(2), CH, "release");
        t.add_channel_message(MessageId(5), CH, "RELEASE");
        t.add_channel_message(MessageId(9), CH, "chat");
        t.add_wildcard_mention(MessageId(9));
        t.add_channel_message(MessageId(12), CH, "hidden");
        t.set_topic_policy(CH, "hidden", VisibilityPolicy::Muted);
        t.add_mention(MessageId(2));

        let entries = t.inbox_entries();
        let summary: Vec<(ConversationKey, usize, bool, bool, u64)> = entries
            .iter()
            .map(|e| {
                assert!(!e.muted);
                (
                    e.conversation.clone(),
                    e.unread_count,
                    e.has_mention,
                    e.has_wildcard_mention,
                    e.latest_unread_id.0,
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                (
                    ConversationKey::channel_topic(CH, "chat"),
                    1,
                    false,
                    true,
                    9
                ),
                // The Topic keeps the name of its highest unread message.
                (
                    ConversationKey::channel_topic(CH, "Release"),
                    3,
                    true,
                    false,
                    7
                ),
                (
                    ConversationKey::DirectMessage(dm.to_vec()),
                    1,
                    false,
                    false,
                    4
                ),
            ]
        );
        assert!(t.topic_has_mention(CH, "RELEASE"));
        assert!(!t.topic_has_mention(CH, "chat"));
        assert!(!t.dm_has_mention(&dm));
        t.add_mention(MessageId(4));
        assert!(t.dm_has_mention(&dm));

        t.mark_read(&[MessageId(2), MessageId(5), MessageId(7)]);
        assert!(!t.topic_has_mention(CH, "release"));
        assert_eq!(t.inbox_entries().len(), 2);
    }

    #[test]
    fn removing_a_channel_drops_its_unreads_and_mute() {
        let mut t = UnreadTracker::new();
        t.set_channel_muted(CH, true);
        t.set_topic_policy(CH, "a", VisibilityPolicy::Followed);
        t.add_channel_message(MessageId(1), CH, "a");
        t.add_channel_message(MessageId(2), CH, "b");
        t.add_mention(MessageId(2));
        t.add_channel_message(MessageId(3), ChannelId(10), "a");
        t.remove_channel(CH);
        assert!(!t.is_channel_muted(CH));
        assert_eq!(t.unread_message_ids(), vec![MessageId(3)]);
        assert!(t.mention_ids().is_empty());
        assert_eq!(t.topic_policy(CH, "a"), VisibilityPolicy::Followed);
    }

    #[test]
    fn load_snapshot_huddles_includes_self_and_ignores_empty_user_ids() {
        let mut t = UnreadTracker::new();
        let dto = zapi::UnreadMsgsDto {
            huddles: vec![
                zapi::UnreadGroupDmDto {
                    user_ids_string: "5,7".to_owned(),
                    unread_message_ids: vec![10],
                },
                zapi::UnreadGroupDmDto {
                    user_ids_string: String::new(),
                    unread_message_ids: vec![11],
                },
                zapi::UnreadGroupDmDto {
                    user_ids_string: "abc".to_owned(),
                    unread_message_ids: vec![12],
                },
                zapi::UnreadGroupDmDto {
                    user_ids_string: "5,abc,7".to_owned(),
                    unread_message_ids: vec![13],
                },
            ],
            ..zapi::UnreadMsgsDto::default()
        };
        t.load_snapshot(&dto, Some(UserId(1)));
        assert_eq!(t.dm_unread_count(&[UserId(1), UserId(5), UserId(7)]), 1);
        assert_eq!(t.total_unread_count(), 1);
        assert!(
            t.dm_unreads.keys().all(|k| !k.is_empty()),
            "empty DM key inserted: {:?}",
            t.dm_unreads.keys().collect::<Vec<_>>()
        );
    }
}
