//! Message pages being fetched, and the events that overtake them.
//!
//! The server builds a page at some moment and the client receives it later. Events for the
//! time in between are already applied when the page arrives, so storing the page as it is would
//! undo them. [`PageFetches`] keeps those events while a page is on its way, and [`replay`]
//! applies them to the page. Replaying an event the page already reflects changes nothing.

use std::collections::{BTreeSet, VecDeque};
use std::fmt;

use zapi::{DisplayRecipient, MessageDto, ReactionDto, SubmessageDto};

use crate::{AccountId, ChannelId, ConversationKey, MessageId};

/// Events kept while pages are being fetched. Past this, the oldest fetch is given up: its page
/// is still accepted, but events from before the kept ones are not replayed over it.
const MAX_CHANGES: usize = 2_000;

/// One page of a Conversation's history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryPage {
    Newest,
    /// The page of messages older than this one.
    Before(MessageId),
}

impl From<Option<MessageId>> for HistoryPage {
    fn from(before_id: Option<MessageId>) -> Self {
        before_id.map_or(Self::Newest, Self::Before)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    History(ConversationKey, HistoryPage),
    /// A feed page, by its `feed_generation`.
    Feed(u64),
    /// The newest Direct Messages of every Conversation.
    RecentDms,
    /// The results of an all-Organizations search, by the Account that shows it and its
    /// `all_org_generation`.
    AllOrgSearch(AccountId, u64),
    /// The first message of a Topic.
    TopicStart(ChannelId, String),
}

/// A change to messages, taken from an event. `Debug` prints IDs only.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum LiveChange {
    /// A new message.
    Arrived {
        id: MessageId,
        conversation: ConversationKey,
    },
    Edited {
        id: MessageId,
        html: String,
        rendering_only: bool,
        edit_timestamp: Option<i64>,
    },
    /// The message now has exactly these flags.
    FlagsSet {
        id: MessageId,
        flags: Vec<String>,
    },
    /// The messages now belong to `topic` in `channel`.
    Moved {
        ids: Vec<MessageId>,
        channel: ChannelId,
        topic: String,
    },
    Deleted(Vec<MessageId>),
    Reaction {
        id: MessageId,
        add: bool,
        reaction: ReactionDto,
    },
    Submessage(SubmessageDto),
    /// One flag added to or removed from `ids`, or from every message with `all`.
    FlagChanged {
        ids: Vec<MessageId>,
        all: bool,
        add: bool,
        flag: String,
    },
}

impl LiveChange {
    pub(crate) fn text_or_place_changed(&self) -> Vec<MessageId> {
        match self {
            Self::Edited {
                id,
                rendering_only: false,
                ..
            } => vec![*id],
            Self::Moved { ids, .. } => ids.clone(),
            _ => Vec::new(),
        }
    }
}

impl fmt::Debug for LiveChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Arrived { id, .. } => f.debug_tuple("Arrived").field(id).finish(),
            Self::Edited { id, .. } => f.debug_tuple("Edited").field(id).finish(),
            Self::FlagsSet { id, .. } => f.debug_tuple("FlagsSet").field(id).finish(),
            Self::Moved { ids, .. } => f.debug_tuple("Moved").field(ids).finish(),
            Self::Deleted(ids) => f.debug_tuple("Deleted").field(ids).finish(),
            Self::Reaction { id, .. } => f.debug_tuple("Reaction").field(id).finish(),
            Self::Submessage(sub) => f.debug_tuple("Submessage").field(&sub.message_id).finish(),
            Self::FlagChanged { ids, .. } => f.debug_tuple("FlagChanged").field(ids).finish(),
        }
    }
}

/// The pages one Account is waiting for, and the changes received since the oldest was asked for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PageFetches {
    /// Each target with the sequence number of the first change it has to be corrected by, in
    /// the order the fetches started.
    in_flight: Vec<(Target, u64)>,
    changes: VecDeque<LiveChange>,
    /// The sequence number of `changes[0]`.
    first: u64,
}

impl PageFetches {
    pub fn begin_history(&mut self, conversation: ConversationKey, page: HistoryPage) {
        self.begin(Target::History(conversation, page));
    }

    pub fn begin_feed(&mut self, generation: u64) {
        self.begin(Target::Feed(generation));
    }

    pub fn begin_recent_dms(&mut self) {
        self.begin(Target::RecentDms);
    }

    pub fn begin_all_org_search(&mut self, viewer: &AccountId, generation: u64) {
        self.begin(Target::AllOrgSearch(viewer.clone(), generation));
    }

    pub fn begin_topic_start(&mut self, channel: ChannelId, topic: &str) {
        self.begin(Target::TopicStart(channel, topic.to_owned()));
    }

    fn begin(&mut self, target: Target) {
        let next = self.first + self.changes.len() as u64;
        self.in_flight.push((target, next));
    }

    /// Records a change for the pages on their way. `change` does not run when there are none.
    pub fn record(&mut self, change: impl FnOnce() -> LiveChange) {
        if self.in_flight.is_empty() {
            return;
        }
        self.changes.push_back(change());
        if self.changes.len() > MAX_CHANGES {
            let first = self.first;
            self.in_flight.retain(|(_, start)| *start != first);
            self.trim();
        }
    }

    /// Ends the fetch of a history page and returns the changes to replay over it. A page whose
    /// fetch was given up gets every change still kept, and the other fetches keep theirs.
    pub fn finish_history(
        &mut self,
        conversation: &ConversationKey,
        page: HistoryPage,
    ) -> Vec<LiveChange> {
        self.finish(&Target::History(conversation.clone(), page))
    }

    pub fn finish_feed(&mut self, generation: u64) -> Vec<LiveChange> {
        self.finish(&Target::Feed(generation))
    }

    pub fn finish_recent_dms(&mut self) -> Vec<LiveChange> {
        self.finish(&Target::RecentDms)
    }

    pub fn finish_all_org_search(
        &mut self,
        viewer: &AccountId,
        generation: u64,
    ) -> Vec<LiveChange> {
        self.finish(&Target::AllOrgSearch(viewer.clone(), generation))
    }

    pub fn fail_all_org_search(&mut self, viewer: &AccountId, generation: u64) {
        self.forget_last(&Target::AllOrgSearch(viewer.clone(), generation));
    }

    pub fn finish_topic_start(&mut self, channel: ChannelId, topic: &str) -> Vec<LiveChange> {
        self.finish(&Target::TopicStart(channel, topic.to_owned()))
    }

    pub fn fail_topic_start(&mut self, channel: ChannelId, topic: &str) {
        self.forget_last(&Target::TopicStart(channel, topic.to_owned()));
    }

    /// Ends the failed fetch of the newest Direct Messages.
    pub fn fail_recent_dms(&mut self) {
        self.forget_last(&Target::RecentDms);
    }

    pub fn is_fetching_recent_dms(&self) -> bool {
        self.in_flight.iter().any(|(t, _)| *t == Target::RecentDms)
    }

    /// Ends the failed fetch of `page`. Other pages of the Conversation stay in flight.
    pub fn fail_history(&mut self, conversation: &ConversationKey, page: HistoryPage) {
        self.forget_last(&Target::History(conversation.clone(), page));
    }

    /// Forgets every fetch, as the supervisor does when it replaces its queue. Returns the
    /// history pages that were on their way for `conversation`.
    pub fn clear(&mut self, conversation: Option<&ConversationKey>) -> Vec<HistoryPage> {
        self.changes.clear();
        std::mem::take(&mut self.in_flight)
            .into_iter()
            .filter_map(|(target, _)| match target {
                Target::History(c, page) if Some(&c) == conversation => Some(page),
                _ => None,
            })
            .collect()
    }

    /// Two equal fetches cannot be told apart when one ends. Replaying from the start of the
    /// first and forgetting the last leaves both pages with every change they need.
    fn finish(&mut self, target: &Target) -> Vec<LiveChange> {
        let started = self.in_flight.iter().find(|(t, _)| t == target);
        let start = started.map_or(self.first, |(_, start)| *start);
        let skip = usize::try_from(start - self.first).unwrap_or(usize::MAX);
        let changes = self.changes.iter().skip(skip).cloned().collect();
        self.forget_last(target);
        changes
    }

    fn forget_last(&mut self, target: &Target) {
        if let Some(last) = self.in_flight.iter().rposition(|(t, _)| t == target) {
            self.in_flight.remove(last);
            self.trim();
        }
    }

    /// Drops the changes that no remaining fetch needs.
    fn trim(&mut self) {
        let end = self.first + self.changes.len() as u64;
        let needed = self.in_flight.iter().map(|(_, s)| *s).min().unwrap_or(end);
        let drop = usize::try_from(needed - self.first).unwrap_or(usize::MAX);
        self.changes.drain(..drop.min(self.changes.len()));
        self.first = needed;
    }
}

/// Applies `changes` to a page, oldest first. `channel_name` gives a moved message its new
/// Channel's name. When the Channel is unknown the name is left empty, so that the old Channel's
/// name is not learned for it.
pub(crate) fn replay(
    changes: &[LiveChange],
    page: &mut Vec<MessageDto>,
    channel_name: impl Fn(ChannelId) -> Option<String>,
) {
    for change in changes {
        match change {
            LiveChange::Arrived { .. } => {}
            LiveChange::Deleted(ids) => page.retain(|m| !ids.contains(&MessageId(m.id))),
            LiveChange::Edited {
                id,
                html,
                rendering_only,
                edit_timestamp,
            } => on_message(page, *id, |m| {
                m.content.clone_from(html);
                if !rendering_only {
                    m.last_edit_timestamp = edit_timestamp.or(m.last_edit_timestamp);
                }
            }),
            LiveChange::FlagsSet { id, flags } => {
                on_message(page, *id, |m| m.flags.clone_from(flags));
            }
            LiveChange::Moved {
                ids,
                channel,
                topic,
            } => {
                for m in page.iter_mut().filter(|m| ids.contains(&MessageId(m.id))) {
                    m.stream_id = Some(channel.0);
                    m.subject.clone_from(topic);
                    m.display_recipient =
                        DisplayRecipient::Channel(channel_name(*channel).unwrap_or_default());
                }
            }
            LiveChange::Reaction { id, add, reaction } => on_message(page, *id, |m| {
                m.reactions.retain(|r| {
                    (r.user_id, &r.reaction_type, &r.emoji_code)
                        != (
                            reaction.user_id,
                            &reaction.reaction_type,
                            &reaction.emoji_code,
                        )
                });
                if *add {
                    m.reactions.push(reaction.clone());
                }
            }),
            LiveChange::Submessage(sub) => on_message(page, MessageId(sub.message_id), |m| {
                if m.submessages.iter().all(|s| s.id != sub.id) {
                    m.submessages.push(sub.clone());
                    m.submessages.sort_by_key(|s| s.id);
                }
            }),
            LiveChange::FlagChanged {
                ids,
                all,
                add,
                flag,
            } => {
                for m in page
                    .iter_mut()
                    .filter(|m| *all || ids.contains(&MessageId(m.id)))
                {
                    m.flags.retain(|f| f != flag);
                    if *add {
                        m.flags.push(flag.clone());
                    }
                }
            }
        }
    }
}

fn on_message(page: &mut [MessageDto], id: MessageId, change: impl FnOnce(&mut MessageDto)) {
    if let Some(message) = page.iter_mut().find(|m| m.id == id.0) {
        change(message);
    }
}

/// The messages that `changes` brought into `conversation` and left there, new or moved. A page
/// built before they came lacks them.
pub(crate) fn arrivals(
    changes: &[LiveChange],
    conversation: &ConversationKey,
) -> BTreeSet<MessageId> {
    let mut found = BTreeSet::new();
    for change in changes {
        match change {
            LiveChange::Arrived {
                id,
                conversation: c,
            } if c == conversation => {
                found.insert(*id);
            }
            LiveChange::Moved {
                ids,
                channel,
                topic,
            } => {
                let here = matches!(conversation, ConversationKey::ChannelTopic { channel_id, topic: t }
                    if channel_id == channel && t == topic);
                for id in ids {
                    if here {
                        found.insert(*id);
                    } else {
                        found.remove(id);
                    }
                }
            }
            LiveChange::Deleted(ids) => {
                for id in ids {
                    found.remove(id);
                }
            }
            _ => {}
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conv(topic: &str) -> ConversationKey {
        ConversationKey::channel_topic(ChannelId(9), topic)
    }

    fn deleted(id: u64) -> LiveChange {
        LiveChange::Deleted(vec![MessageId(id)])
    }

    #[test]
    fn a_page_gets_the_changes_since_its_own_fetch() {
        let mut pages = PageFetches::default();
        pages.record(|| panic!("nothing is in flight"));
        pages.begin_history(conv("a"), HistoryPage::Newest);
        pages.record(|| deleted(1));
        pages.begin_feed(7);
        pages.record(|| deleted(2));
        assert_eq!(pages.finish_feed(7), [deleted(2)]);
        assert_eq!(
            pages.finish_history(&conv("a"), HistoryPage::Newest),
            [deleted(1), deleted(2)]
        );
        assert!(pages.changes.is_empty(), "nobody needs them any more");
    }

    #[test]
    fn equal_fetches_and_failures_keep_every_change_still_needed() {
        let mut pages = PageFetches::default();
        pages.begin_history(conv("a"), HistoryPage::Newest);
        pages.record(|| deleted(1));
        pages.begin_history(conv("a"), HistoryPage::Newest);
        pages.record(|| deleted(2));
        for _ in 0..2 {
            assert_eq!(
                pages.finish_history(&conv("a"), HistoryPage::Newest),
                [deleted(1), deleted(2)]
            );
        }

        let older = HistoryPage::Before(MessageId(5));
        pages.begin_history(conv("a"), HistoryPage::Newest);
        pages.record(|| deleted(3));
        pages.begin_history(conv("a"), older);
        pages.record(|| deleted(4));
        pages.fail_history(&conv("b"), HistoryPage::Newest);
        pages.fail_history(&conv("a"), HistoryPage::Newest);
        assert_eq!(
            pages.in_flight,
            [(Target::History(conv("a"), older), pages.first)],
            "only the page that failed is forgotten"
        );
        assert_eq!(pages.finish_history(&conv("a"), older), [deleted(4)]);
    }

    #[test]
    fn a_page_whose_fetch_was_given_up_leaves_the_other_fetches_alone() {
        let older = HistoryPage::Before(MessageId(1_000));
        let mut pages = PageFetches::default();
        pages.begin_history(conv("a"), HistoryPage::Newest);
        pages.record(|| deleted(1));
        pages.begin_history(conv("a"), older);
        for id in 0..MAX_CHANGES as u64 {
            pages.record(|| deleted(id));
        }
        assert_eq!(pages.in_flight.len(), 1, "the newest page was given up");
        for page in [HistoryPage::Newest, older] {
            let changes = pages.finish_history(&conv("a"), page);
            assert_eq!(changes.len(), MAX_CHANGES, "{page:?}");
        }
        assert!(pages.changes.is_empty());
    }

    #[test]
    fn a_fetch_that_never_ends_does_not_keep_changes_without_limit() {
        let mut pages = PageFetches::default();
        pages.begin_feed(1);
        for id in 0..MAX_CHANGES as u64 {
            pages.record(|| deleted(id));
        }
        pages.begin_history(conv("a"), HistoryPage::Newest);
        pages.record(|| deleted(9_999));
        assert_eq!(pages.changes.len(), 1);
        assert_eq!(
            pages.finish_history(&conv("a"), HistoryPage::Newest),
            [deleted(9_999)]
        );
    }
}
