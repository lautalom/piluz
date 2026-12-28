//! Identifiers and keys shared across the model.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::ModelError;

/// Opaque local identifier for one Account. Never derived from or equal to an email address;
/// it names the Account's SQLite file and keychain entry.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct AccountId(pub String);

impl AccountId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AccountId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct UserId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ChannelId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct MessageId(pub u64);

/// One Conversation: a Channel and Topic, or a Direct Message recipient set.
///
/// `DirectMessage` holds every participant, including the current user, sorted and
/// deduplicated. Build it with [`ConversationKey::direct_message`] to keep that invariant.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ConversationKey {
    ChannelTopic {
        channel_id: ChannelId,
        topic: String,
    },
    DirectMessage(Vec<UserId>),
}

impl ConversationKey {
    pub fn channel_topic(channel_id: ChannelId, topic: impl Into<String>) -> Self {
        Self::ChannelTopic {
            channel_id,
            topic: topic.into(),
        }
    }

    /// Sorts and deduplicates `users`.
    pub fn direct_message(users: impl IntoIterator<Item = UserId>) -> Self {
        let mut users: Vec<UserId> = users.into_iter().collect();
        users.sort_unstable();
        users.dedup();
        Self::DirectMessage(users)
    }

    /// The participants other than `self_id`, as the `dm` narrow and send APIs expect. A
    /// self-DM keeps the single participant.
    pub fn dm_recipients(&self, self_id: Option<UserId>) -> Option<Vec<u64>> {
        let ConversationKey::DirectMessage(users) = self else {
            return None;
        };
        let others: Vec<u64> = users
            .iter()
            .filter(|u| Some(**u) != self_id)
            .map(|u| u.0)
            .collect();
        Some(if others.is_empty() {
            users.iter().map(|u| u.0).collect()
        } else {
            others
        })
    }
}

/// A user's per-Topic override (GLOSSARY: Visibility Policy).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum VisibilityPolicy {
    #[default]
    None,
    Muted,
    Unmuted,
    Followed,
}

impl VisibilityPolicy {
    /// The integer used by `POST /user_topics` and `user_topic` events.
    pub fn as_api(self) -> u8 {
        match self {
            VisibilityPolicy::None => 0,
            VisibilityPolicy::Muted => 1,
            VisibilityPolicy::Unmuted => 2,
            VisibilityPolicy::Followed => 3,
        }
    }
}

impl TryFrom<u8> for VisibilityPolicy {
    type Error = ModelError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(VisibilityPolicy::None),
            1 => Ok(VisibilityPolicy::Muted),
            2 => Ok(VisibilityPolicy::Unmuted),
            3 => Ok(VisibilityPolicy::Followed),
            other => Err(ModelError::InvalidVisibilityPolicy(other)),
        }
    }
}

/// Where a Draft belongs.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum DraftKey {
    Conversation(ConversationKey),
    /// A message for a Topic the user has not named yet.
    NewTopic {
        channel_id: ChannelId,
    },
}

/// A [`DraftKey`] as `Debug` may print it: Topic names and user IDs stay out.
pub struct RedactedDraftKey<'a>(pub &'a DraftKey);

impl fmt::Debug for RedactedDraftKey<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            DraftKey::Conversation(ConversationKey::ChannelTopic { channel_id, .. }) => f
                .debug_struct("ChannelTopic")
                .field("channel_id", channel_id)
                .finish_non_exhaustive(),
            DraftKey::Conversation(ConversationKey::DirectMessage(users)) => f
                .debug_struct("DirectMessage")
                .field("users", &users.len())
                .finish(),
            DraftKey::NewTopic { channel_id } => f
                .debug_struct("NewTopic")
                .field("channel_id", channel_id)
                .finish(),
        }
    }
}

/// Draft or composer text. `Debug` prints `[REDACTED]` so message bodies stay out of
/// logs.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftText(pub String);

impl fmt::Debug for DraftText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

/// The message of the Account's outbox that is on its way, or the last Draft that could not be
/// submitted. One send runs at a time. `Debug` prints the length of the submitted text, never the
/// text or a Topic name.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SendState {
    #[default]
    Idle,
    /// `body` is the text as submitted, and `key` the Draft it came from, which is empty or holds
    /// newer text by now. `to` is the Conversation it goes to, which [`DraftKey::NewTopic`] does
    /// not name.
    Sending {
        key: DraftKey,
        body: String,
        to: ConversationKey,
    },
    /// The Draft `key` still has its text: a new Topic needs a name, for example. A message that
    /// failed after it was submitted is an [`OutboxEntry`](crate::OutboxEntry).
    Failed { key: DraftKey, error: String },
}

impl SendState {
    /// The Draft being sent, or the one that could not be submitted.
    pub fn key(&self) -> Option<&DraftKey> {
        match self {
            SendState::Idle => None,
            SendState::Sending { key, .. } | SendState::Failed { key, .. } => Some(key),
        }
    }

    pub fn is_sending(&self) -> bool {
        matches!(self, SendState::Sending { .. })
    }

    /// The state to show in the composer of `key`: a failure belongs to its own Draft only.
    pub fn for_composer(&self, key: Option<&DraftKey>) -> &SendState {
        match self {
            SendState::Failed { key: failed, .. } if Some(failed) != key => &SendState::Idle,
            state => state,
        }
    }
}

impl fmt::Debug for SendState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SendState::Idle => f.write_str("Idle"),
            SendState::Sending { key, body, to: _ } => f
                .debug_struct("Sending")
                .field("key", &RedactedDraftKey(key))
                .field("body_len", &body.len())
                .finish_non_exhaustive(),
            SendState::Failed { key, error } => f
                .debug_struct("Failed")
                .field("key", &RedactedDraftKey(key))
                .field("error", error)
                .finish(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_message_keys_are_sorted_and_deduplicated() {
        let key = ConversationKey::direct_message([UserId(9), UserId(3), UserId(9), UserId(5)]);
        assert_eq!(
            key,
            ConversationKey::DirectMessage(vec![UserId(3), UserId(5), UserId(9)])
        );
        assert_eq!(key.dm_recipients(Some(UserId(3))), Some(vec![5, 9]));
        let self_dm = ConversationKey::direct_message([UserId(3)]);
        assert_eq!(self_dm.dm_recipients(Some(UserId(3))), Some(vec![3]));
    }

    #[test]
    fn visibility_policy_round_trips_api_values() -> Result<(), ModelError> {
        for v in 0..4u8 {
            assert_eq!(VisibilityPolicy::try_from(v)?.as_api(), v);
        }
        assert!(VisibilityPolicy::try_from(4).is_err());
        Ok(())
    }

    #[test]
    fn draft_text_debug_hides_content() {
        assert_eq!(
            format!("{:?}", DraftText("secret plan".to_owned())),
            "[REDACTED]"
        );
    }

    #[test]
    fn send_state_names_its_draft_and_hides_the_submitted_text() {
        let key = |id| DraftKey::NewTopic {
            channel_id: ChannelId(id),
        };
        let sending = SendState::Sending {
            key: key(1),
            body: "secret plan".to_owned(),
            to: ConversationKey::channel_topic(ChannelId(1), "secret topic"),
        };
        let shown = format!("{sending:?} {sending:#?}");
        assert!(!shown.contains("secret"), "{shown}");
        assert!(shown.contains("body_len: 11"), "{shown}");
        assert_eq!(sending.key(), Some(&key(1)));
        assert_eq!(sending.for_composer(Some(&key(2))), &sending);

        let failed = SendState::Failed {
            key: key(1),
            error: "no".to_owned(),
        };
        assert_eq!(failed.for_composer(Some(&key(1))), &failed);
        assert_eq!(failed.for_composer(Some(&key(2))), &SendState::Idle);
        assert_eq!(failed.for_composer(None), &SendState::Idle);

        // Nor does the Draft of a Conversation name its Topic.
        let to = ConversationKey::channel_topic(ChannelId(1), "secret topic");
        let key = DraftKey::Conversation(to.clone());
        let sending = SendState::Sending {
            key: key.clone(),
            body: String::new(),
            to,
        };
        let failed = SendState::Failed {
            key,
            error: "no".to_owned(),
        };
        let shown = format!("{sending:?} {failed:?}");
        assert!(!shown.contains("secret"), "{shown}");
        assert_eq!(SendState::Idle.key(), None);
    }
}
