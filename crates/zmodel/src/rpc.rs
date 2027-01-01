//! Unified per-Account request/response RPC vocabulary shared across `zmodel`, `zsync`, and `app`.
//!
//! [`AccountRequest`] and [`AccountResponse`] replace the four-way mirrored enums that used to be
//! duplicated across `zmodel::Effect`, `zmodel::ModelInput`, `zsync::SyncCommand`, and
//! `zsync::SyncSignal`.
//!
//! `Debug` implementations redact message content, search narrows, topic names, channel names,
//! raw Markdown, and avatar URLs, printing IDs and lengths only.

use std::fmt;

use zapi::{
    Anchor, FlagOp, FlagsForNarrowRequest, GetMessagesQuery, MessageDto, ReactionRequest,
    SendMessageRequest, TypingRequest, UpdateMessageRequest,
};

use crate::{
    ActiveView, AllOrgSearch, AvatarError, ChannelId, ConversationKey, DeleteFailure, DraftKey,
    MessageId, OwnUpdateError, RedactedDraftKey, SendFailure, SentLookup, TopicSummary, UserStatus,
    VisibilityPolicy,
};

/// Prints a Conversation as IDs, without its Topic name.
pub(crate) struct ConversationIds<'a>(pub(crate) &'a ConversationKey);

impl fmt::Debug for ConversationIds<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            ConversationKey::ChannelTopic { channel_id, topic } => f
                .debug_struct("ChannelTopic")
                .field("channel_id", channel_id)
                .field("topic_len", &topic.len())
                .finish(),
            ConversationKey::DirectMessage(users) => {
                f.debug_tuple("DirectMessage").field(users).finish()
            }
        }
    }
}

/// Formats a `Result<String, String>` whose `Ok` payload must stay out of logs.
pub(crate) struct RedactedResult<'a>(
    pub(crate) &'a Result<String, String>,
    pub(crate) &'static str,
);

impl fmt::Debug for RedactedResult<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Ok(value) => f.debug_struct("Ok").field(self.1, &value.len()).finish(),
            Err(reason) => f.debug_tuple("Err").field(reason).finish(),
        }
    }
}

/// The message a history query is anchored at, which is the oldest one loaded when it asks for an
/// older page.
pub fn history_before_id(query: &GetMessagesQuery) -> Option<MessageId> {
    match query.anchor {
        Anchor::Message(id) => Some(MessageId(id)),
        _ => None,
    }
}

/// One network request to a single Account's Zulip server.
///
/// `Debug` omits message bodies, search queries, topic names, channel names, and submessage
/// payloads.
#[derive(Clone, PartialEq)]
pub enum AccountRequest {
    /// `GET /messages` for a Conversation.
    FetchHistory {
        conversation: ConversationKey,
        query: GetMessagesQuery,
    },
    /// `GET /messages` for a feed view (Combined Feed, Starred, Mentions, or Search).
    FetchFeed {
        view: ActiveView,
        generation: u64,
        query: GetMessagesQuery,
    },
    /// `GET /messages` for the newest Direct Messages of every Conversation.
    FetchRecentDms { query: GetMessagesQuery },
    /// `GET /messages` for an all-Organizations search.
    FetchAllOrgSearch {
        search: AllOrgSearch,
        query: GetMessagesQuery,
    },
    /// `GET /users/me/{channel_id}/topics`. `allow_empty_topic_name` is set only at FL 334+.
    FetchChannelTopics {
        channel_id: ChannelId,
        allow_empty_topic_name: bool,
    },
    /// `GET /messages` for the first message of a Topic.
    FetchTopicStart {
        channel_id: ChannelId,
        topic: String,
        query: GetMessagesQuery,
    },
    /// `POST /messages` for an outbox entry.
    SendMessage { request: SendMessageRequest },
    /// Looks for a message that may have been sent.
    FindSent { lookup: SentLookup },
    /// `POST /messages` for a standalone reply (such as a notification reply, with no Draft or
    /// outbox entry).
    SendReply {
        conversation: ConversationKey,
        request: SendMessageRequest,
    },
    /// `GET /messages/{id}` for the raw Markdown source.
    FetchRawMessage { message_id: MessageId },
    /// `GET /messages/{id}`, to learn which Conversation a linked message is in now.
    LocateMessage {
        message_id: MessageId,
        allow_empty_topic_name: bool,
    },
    /// `PATCH /messages/{id}`.
    EditMessage {
        message_id: MessageId,
        request: UpdateMessageRequest,
    },
    /// `DELETE /messages/{id}`.
    DeleteMessage { message_id: MessageId },
    /// Adds the reaction when `add` is true and removes it otherwise.
    ToggleReaction {
        message_id: MessageId,
        add: bool,
        request: ReactionRequest,
    },
    /// `DELETE /users/me/avatar`.
    ResetAvatar,
    /// `PATCH /settings` for `presence_enabled`.
    SetPresenceEnabled { enabled: bool },
    /// `POST /users/me/status`.
    SetStatus { status: UserStatus },
    /// `POST /typing`. Fire-and-forget; failures are only logged.
    SetTyping { request: TypingRequest },
    /// `POST /messages/flags`.
    MarkFlags {
        message_ids: Vec<MessageId>,
        op: FlagOp,
        flag: String,
    },
    /// `POST /messages/flags/narrow`, carrying the local `message_ids` that must be rolled back
    /// if the request fails.
    MarkFlagsForNarrow {
        message_ids: Vec<MessageId>,
        request: FlagsForNarrowRequest,
    },
    /// `POST /user_topics`.
    UpdateUserTopic {
        channel_id: ChannelId,
        topic: String,
        policy: VisibilityPolicy,
        previous_policy: VisibilityPolicy,
    },
    /// `POST /users/me/subscriptions`.
    SubscribeChannel { channel_id: ChannelId, name: String },
    /// `DELETE /users/me/subscriptions`.
    UnsubscribeChannel { channel_id: ChannelId, name: String },
    /// `POST /users/me/subscriptions/properties`.
    SetChannelMuted {
        channel_id: ChannelId,
        muted: bool,
        previous_muted: bool,
    },
    /// `POST /users/me/subscriptions/properties`.
    SetChannelColor {
        channel_id: ChannelId,
        color: String,
        previous_color: Option<String>,
    },
    /// `POST /submessage` for a poll or todo widget.
    PostSubmessage {
        message_id: MessageId,
        msg_type: String,
        content: String,
    },
    /// `POST /reminders`.
    CreateReminder {
        message_id: MessageId,
        deliver_at: i64,
    },
    /// `POST /scheduled_messages`.
    CreateScheduledMessage {
        draft_key: DraftKey,
        request: SendMessageRequest,
        deliver_at: i64,
    },
}

impl AccountRequest {
    /// Whether this request is a read/fetch (paused on realm rate limits and aborted on queue
    /// expiry) rather than a user-initiated write.
    pub fn is_read(&self) -> bool {
        matches!(
            self,
            Self::FetchHistory { .. }
                | Self::FetchFeed { .. }
                | Self::FetchRecentDms { .. }
                | Self::FetchAllOrgSearch { .. }
                | Self::FetchChannelTopics { .. }
                | Self::FetchTopicStart { .. }
        )
    }

    /// Synthesizes the failure response for a request that failed before completing (queue full,
    /// supervisor stopped, or task cut off in flight). Returns `None` for fire-and-forget
    /// requests (`SetTyping`).
    ///
    /// When `cut_off` is true, a `SendMessage` may have reached the server so it reports
    /// [`SendFailure::Unknown`]; otherwise it reports [`SendFailure::NotSent`].
    pub fn into_failure(&self, error: String, cut_off: bool) -> Option<AccountResponse> {
        Some(match self {
            Self::FetchHistory {
                conversation,
                query,
            } => AccountResponse::HistoryFailed {
                conversation: conversation.clone(),
                before_id: history_before_id(query),
                error,
            },
            Self::FetchFeed {
                view, generation, ..
            } => AccountResponse::FeedFailed {
                view: view.clone(),
                generation: *generation,
                error,
            },
            Self::FetchRecentDms { .. } => AccountResponse::RecentDmsFailed { error },
            Self::FetchAllOrgSearch { search, .. } => AccountResponse::AllOrgSearchFetchFailed {
                search: search.clone(),
                error,
            },
            Self::FetchChannelTopics { channel_id, .. } => AccountResponse::TopicsFailed {
                channel_id: *channel_id,
                error,
            },
            Self::FetchTopicStart {
                channel_id, topic, ..
            } => AccountResponse::TopicStartFailed {
                channel_id: *channel_id,
                topic: topic.clone(),
                error,
            },
            Self::SendMessage { request } => AccountResponse::SendFinished {
                local_id: request.local_id.clone().unwrap_or_default(),
                result: Err(if cut_off {
                    SendFailure::Unknown { error }
                } else {
                    SendFailure::NotSent {
                        error,
                        retry_after_secs: None,
                    }
                }),
            },
            Self::FindSent { lookup } => AccountResponse::SentLookedUp {
                local_id: lookup.local_id.clone(),
                result: Err(error),
            },
            Self::SendReply { conversation, .. } => AccountResponse::ReplyFinished {
                conversation: conversation.clone(),
                result: Err(error),
            },
            Self::FetchRawMessage { message_id } => AccountResponse::RawMessageLoaded {
                message_id: *message_id,
                result: Err(error),
            },
            Self::LocateMessage { message_id, .. } => AccountResponse::MessageLocated {
                message_id: *message_id,
                result: Err(error),
            },
            Self::EditMessage { message_id, .. } => AccountResponse::EditMessageFinished {
                message_id: *message_id,
                result: Err(error),
            },
            Self::DeleteMessage { message_id } => AccountResponse::DeleteMessageFinished {
                message_id: *message_id,
                result: Err(DeleteFailure::Request(error)),
            },
            Self::ToggleReaction { message_id, .. } => AccountResponse::ReactionFinished {
                message_id: *message_id,
                result: Err(error),
            },
            Self::ResetAvatar => AccountResponse::AvatarUpdated {
                uploaded: false,
                result: Err(AvatarError::Request(error)),
            },
            Self::SetPresenceEnabled { enabled } => AccountResponse::PresenceEnabledUpdated {
                enabled: *enabled,
                result: Err(OwnUpdateError::Request(error)),
            },
            Self::SetStatus { status } => AccountResponse::StatusUpdated {
                status: status.clone(),
                result: Err(OwnUpdateError::Request(error)),
            },
            Self::SetTyping { .. } => return None,
            Self::MarkFlags {
                message_ids,
                op,
                flag,
            } => AccountResponse::FlagsUpdated {
                message_ids: message_ids.clone(),
                op: *op,
                flag: flag.clone(),
                result: Err(error),
            },
            Self::MarkFlagsForNarrow {
                message_ids,
                request,
            } => AccountResponse::FlagsUpdated {
                message_ids: message_ids.clone(),
                op: request.op,
                flag: request.flag.clone(),
                result: Err(error),
            },
            Self::UpdateUserTopic {
                channel_id,
                topic,
                previous_policy,
                ..
            } => AccountResponse::TopicVisibilityUpdated {
                channel_id: *channel_id,
                topic: topic.clone(),
                previous_policy: *previous_policy,
                result: Err(error),
            },
            Self::SubscribeChannel { channel_id, .. } => {
                AccountResponse::ChannelSubscriptionFinished {
                    channel_id: *channel_id,
                    subscribed: true,
                    result: Err(error),
                }
            }
            Self::UnsubscribeChannel { channel_id, .. } => {
                AccountResponse::ChannelSubscriptionFinished {
                    channel_id: *channel_id,
                    subscribed: false,
                    result: Err(error),
                }
            }
            Self::SetChannelMuted {
                channel_id,
                previous_muted,
                ..
            } => AccountResponse::ChannelMuteUpdated {
                channel_id: *channel_id,
                previous_muted: *previous_muted,
                result: Err(error),
            },
            Self::SetChannelColor {
                channel_id,
                previous_color,
                ..
            } => AccountResponse::ChannelColorUpdated {
                channel_id: *channel_id,
                previous_color: previous_color.clone(),
                result: Err(error),
            },
            Self::PostSubmessage { message_id, .. } => AccountResponse::SubmessagePosted {
                message_id: *message_id,
                result: Err(error),
            },
            Self::CreateReminder { deliver_at, .. } => AccountResponse::ReminderCreated {
                deliver_at: *deliver_at,
                result: Err(error),
            },
            Self::CreateScheduledMessage {
                draft_key,
                deliver_at,
                ..
            } => AccountResponse::ScheduledMessageCreated {
                draft_key: draft_key.clone(),
                deliver_at: *deliver_at,
                result: Err(error),
            },
        })
    }

    /// Synthesizes the immediate failure response when the Account has no running supervisor.
    pub fn into_offline_failure(
        &self,
        fetch_error: &str,
        write_error: &str,
    ) -> Option<AccountResponse> {
        match self {
            Self::ResetAvatar => {
                return Some(AccountResponse::AvatarUpdated {
                    uploaded: false,
                    result: Err(AvatarError::Offline),
                });
            }
            Self::SetPresenceEnabled { enabled } => {
                return Some(AccountResponse::PresenceEnabledUpdated {
                    enabled: *enabled,
                    result: Err(OwnUpdateError::Offline),
                });
            }
            Self::SetStatus { status } => {
                return Some(AccountResponse::StatusUpdated {
                    status: status.clone(),
                    result: Err(OwnUpdateError::Offline),
                });
            }
            _ => {}
        }
        let error = if self.is_read() {
            fetch_error
        } else {
            write_error
        };
        self.into_failure(error.to_owned(), false)
    }
}

impl fmt::Debug for AccountRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FetchHistory {
                conversation,
                query,
            } => f
                .debug_struct("FetchHistory")
                .field("conversation", &ConversationIds(conversation))
                .field("anchor", &query.anchor)
                .field("num_before", &query.num_before)
                .field("num_after", &query.num_after)
                .field("narrow_len", &query.narrow.len())
                .finish_non_exhaustive(),
            Self::FetchFeed {
                view,
                generation,
                query,
            } => f
                .debug_struct("FetchFeed")
                .field("view", view)
                .field("generation", generation)
                .field("anchor", &query.anchor)
                .field("num_before", &query.num_before)
                .field("num_after", &query.num_after)
                .field("narrow_len", &query.narrow.len())
                .finish_non_exhaustive(),
            Self::FetchRecentDms { query } => f
                .debug_struct("FetchRecentDms")
                .field("anchor", &query.anchor)
                .field("num_before", &query.num_before)
                .field("num_after", &query.num_after)
                .field("narrow_len", &query.narrow.len())
                .finish_non_exhaustive(),
            Self::FetchAllOrgSearch { search, query } => f
                .debug_struct("FetchAllOrgSearch")
                .field("search", search)
                .field("anchor", &query.anchor)
                .field("num_before", &query.num_before)
                .field("num_after", &query.num_after)
                .field("narrow_len", &query.narrow.len())
                .finish_non_exhaustive(),
            Self::FetchChannelTopics {
                channel_id,
                allow_empty_topic_name,
            } => f
                .debug_struct("FetchChannelTopics")
                .field("channel_id", channel_id)
                .field("allow_empty_topic_name", allow_empty_topic_name)
                .finish(),
            Self::FetchTopicStart {
                channel_id, topic, ..
            } => f
                .debug_struct("FetchTopicStart")
                .field("channel_id", channel_id)
                .field("topic_len", &topic.len())
                .finish_non_exhaustive(),
            Self::SendMessage { request } => f
                .debug_struct("SendMessage")
                .field("request", request)
                .finish(),
            Self::FindSent { lookup } => {
                f.debug_struct("FindSent").field("lookup", lookup).finish()
            }
            Self::SendReply { request, .. } => f
                .debug_struct("SendReply")
                .field("content_len", &request.content.len())
                .finish_non_exhaustive(),
            Self::FetchRawMessage { message_id } => f
                .debug_struct("FetchRawMessage")
                .field("message_id", message_id)
                .finish(),
            Self::LocateMessage { message_id, .. } => f
                .debug_struct("LocateMessage")
                .field("message_id", message_id)
                .finish(),
            Self::EditMessage {
                message_id,
                request,
            } => f
                .debug_struct("EditMessage")
                .field("message_id", message_id)
                .field("request", request)
                .finish(),
            Self::DeleteMessage { message_id } => f
                .debug_struct("DeleteMessage")
                .field("message_id", message_id)
                .finish(),
            Self::ToggleReaction {
                message_id,
                add,
                request,
            } => f
                .debug_struct("ToggleReaction")
                .field("message_id", message_id)
                .field("add", add)
                .field("emoji_name", &request.emoji_name)
                .finish_non_exhaustive(),
            Self::ResetAvatar => f.write_str("ResetAvatar"),
            Self::SetPresenceEnabled { enabled } => f
                .debug_struct("SetPresenceEnabled")
                .field("enabled", enabled)
                .finish(),
            Self::SetStatus { status } => {
                f.debug_struct("SetStatus").field("status", status).finish()
            }
            Self::SetTyping { request } => f
                .debug_struct("SetTyping")
                .field("op", &request.op)
                .finish_non_exhaustive(),
            Self::MarkFlags {
                message_ids,
                op,
                flag,
            } => f
                .debug_struct("MarkFlags")
                .field("messages", &message_ids.len())
                .field("op", op)
                .field("flag", flag)
                .finish(),
            Self::MarkFlagsForNarrow {
                message_ids,
                request,
            } => f
                .debug_struct("MarkFlagsForNarrow")
                .field("messages", &message_ids.len())
                .field("anchor", &request.anchor)
                .field("num_before", &request.num_before)
                .field("num_after", &request.num_after)
                .field("narrow_len", &request.narrow.len())
                .field("op", &request.op)
                .field("flag", &request.flag)
                .finish_non_exhaustive(),
            Self::UpdateUserTopic {
                channel_id,
                topic,
                policy,
                previous_policy,
            } => f
                .debug_struct("UpdateUserTopic")
                .field("channel_id", channel_id)
                .field("topic_len", &topic.len())
                .field("policy", policy)
                .field("previous_policy", previous_policy)
                .finish(),
            Self::SubscribeChannel { channel_id, name } => f
                .debug_struct("SubscribeChannel")
                .field("channel_id", channel_id)
                .field("name_len", &name.len())
                .finish(),
            Self::UnsubscribeChannel { channel_id, name } => f
                .debug_struct("UnsubscribeChannel")
                .field("channel_id", channel_id)
                .field("name_len", &name.len())
                .finish(),
            Self::SetChannelMuted {
                channel_id,
                muted,
                previous_muted,
            } => f
                .debug_struct("SetChannelMuted")
                .field("channel_id", channel_id)
                .field("muted", muted)
                .field("previous_muted", previous_muted)
                .finish(),
            Self::SetChannelColor {
                channel_id,
                color,
                previous_color,
            } => f
                .debug_struct("SetChannelColor")
                .field("channel_id", channel_id)
                .field("color", color)
                .field("previous_color", previous_color)
                .finish(),
            Self::PostSubmessage {
                message_id,
                msg_type,
                content,
            } => f
                .debug_struct("PostSubmessage")
                .field("message_id", message_id)
                .field("msg_type", msg_type)
                .field("content_len", &content.len())
                .finish(),
            Self::CreateReminder {
                message_id,
                deliver_at,
            } => f
                .debug_struct("CreateReminder")
                .field("message_id", message_id)
                .field("deliver_at", deliver_at)
                .finish(),
            Self::CreateScheduledMessage {
                draft_key,
                request,
                deliver_at,
            } => f
                .debug_struct("CreateScheduledMessage")
                .field("draft_key", &RedactedDraftKey(draft_key))
                .field("request", request)
                .field("deliver_at", deliver_at)
                .finish(),
        }
    }
}

/// The answer to one [`AccountRequest`] (or `UploadAvatar`).
///
/// `Debug` omits message bodies, topic names, raw Markdown, and avatar URLs.
#[derive(Clone, PartialEq)]
pub enum AccountResponse {
    HistoryLoaded {
        conversation: ConversationKey,
        before_id: Option<MessageId>,
        messages: Vec<MessageDto>,
        found_oldest: bool,
        found_newest: bool,
    },
    HistoryFailed {
        conversation: ConversationKey,
        before_id: Option<MessageId>,
        error: String,
    },
    FeedLoaded {
        view: ActiveView,
        generation: u64,
        messages: Vec<MessageDto>,
        found_oldest: bool,
        found_newest: bool,
    },
    FeedFailed {
        view: ActiveView,
        generation: u64,
        error: String,
    },
    RecentDmsLoaded {
        messages: Vec<MessageDto>,
    },
    RecentDmsFailed {
        error: String,
    },
    AllOrgSearchFetched {
        search: AllOrgSearch,
        messages: Vec<MessageDto>,
    },
    AllOrgSearchFetchFailed {
        search: AllOrgSearch,
        error: String,
    },
    TopicsLoaded {
        channel_id: ChannelId,
        topics: Vec<TopicSummary>,
    },
    TopicsFailed {
        channel_id: ChannelId,
        error: String,
    },
    TopicStartLoaded {
        channel_id: ChannelId,
        topic: String,
        messages: Vec<MessageDto>,
    },
    TopicStartFailed {
        channel_id: ChannelId,
        topic: String,
        error: String,
    },
    SendFinished {
        local_id: String,
        result: Result<MessageId, SendFailure>,
    },
    SentLookedUp {
        local_id: String,
        result: Result<Option<MessageId>, String>,
    },
    ReplyFinished {
        conversation: ConversationKey,
        result: Result<MessageId, String>,
    },
    RawMessageLoaded {
        message_id: MessageId,
        result: Result<String, String>,
    },
    /// The message a [`AccountRequest::LocateMessage`] asked about.
    MessageLocated {
        message_id: MessageId,
        result: Result<Box<MessageDto>, String>,
    },
    EditMessageFinished {
        message_id: MessageId,
        result: Result<(), String>,
    },
    DeleteMessageFinished {
        message_id: MessageId,
        result: Result<(), DeleteFailure>,
    },
    ReactionFinished {
        message_id: MessageId,
        result: Result<(), String>,
    },
    AvatarUpdated {
        uploaded: bool,
        result: Result<Option<String>, AvatarError>,
    },
    /// The answer to [`AccountRequest::SetPresenceEnabled`], with the value it asked for.
    PresenceEnabledUpdated {
        enabled: bool,
        result: Result<(), OwnUpdateError>,
    },
    /// The answer to [`AccountRequest::SetStatus`], with the status it asked for.
    StatusUpdated {
        status: UserStatus,
        result: Result<(), OwnUpdateError>,
    },
    FlagsUpdated {
        message_ids: Vec<MessageId>,
        op: FlagOp,
        flag: String,
        result: Result<(), String>,
    },
    TopicVisibilityUpdated {
        channel_id: ChannelId,
        topic: String,
        previous_policy: VisibilityPolicy,
        result: Result<(), String>,
    },
    ChannelSubscriptionFinished {
        channel_id: ChannelId,
        subscribed: bool,
        result: Result<(), String>,
    },
    ChannelMuteUpdated {
        channel_id: ChannelId,
        previous_muted: bool,
        result: Result<(), String>,
    },
    ChannelColorUpdated {
        channel_id: ChannelId,
        previous_color: Option<String>,
        result: Result<(), String>,
    },
    SubmessagePosted {
        message_id: MessageId,
        result: Result<(), String>,
    },
    ReminderCreated {
        deliver_at: i64,
        result: Result<(), String>,
    },
    ScheduledMessageCreated {
        draft_key: DraftKey,
        deliver_at: i64,
        result: Result<(), String>,
    },
}

impl fmt::Debug for AccountResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HistoryLoaded {
                conversation,
                before_id,
                messages,
                found_oldest,
                found_newest,
            } => f
                .debug_struct("HistoryLoaded")
                .field("conversation", &ConversationIds(conversation))
                .field("before_id", before_id)
                .field("messages", &messages.len())
                .field("found_oldest", found_oldest)
                .field("found_newest", found_newest)
                .finish(),
            Self::HistoryFailed {
                conversation,
                before_id,
                error,
            } => f
                .debug_struct("HistoryFailed")
                .field("conversation", &ConversationIds(conversation))
                .field("before_id", before_id)
                .field("error", error)
                .finish(),
            Self::FeedLoaded {
                view,
                generation,
                messages,
                found_oldest,
                found_newest,
            } => f
                .debug_struct("FeedLoaded")
                .field("view", view)
                .field("generation", generation)
                .field("messages", &messages.len())
                .field("found_oldest", found_oldest)
                .field("found_newest", found_newest)
                .finish(),
            Self::FeedFailed {
                view,
                generation,
                error,
            } => {
                let mut out = f.debug_struct("FeedFailed");
                match view {
                    ActiveView::Conversation(conv) => out.field("view", &ConversationIds(conv)),
                    other => out.field("view", other),
                };
                out.field("generation", generation)
                    .field("error", error)
                    .finish()
            }
            Self::RecentDmsLoaded { messages } => f
                .debug_struct("RecentDmsLoaded")
                .field("messages", &messages.len())
                .finish(),
            Self::RecentDmsFailed { error } => f
                .debug_struct("RecentDmsFailed")
                .field("error", error)
                .finish(),
            Self::AllOrgSearchFetched { search, messages } => f
                .debug_struct("AllOrgSearchFetched")
                .field("search", search)
                .field("messages", &messages.len())
                .finish(),
            Self::AllOrgSearchFetchFailed { search, error } => f
                .debug_struct("AllOrgSearchFetchFailed")
                .field("search", search)
                .field("error", error)
                .finish(),
            Self::TopicsLoaded { channel_id, topics } => f
                .debug_struct("TopicsLoaded")
                .field("channel_id", channel_id)
                .field("topics", &topics.len())
                .finish(),
            Self::TopicsFailed { channel_id, error } => f
                .debug_struct("TopicsFailed")
                .field("channel_id", channel_id)
                .field("error", error)
                .finish(),
            Self::TopicStartLoaded {
                channel_id,
                topic,
                messages,
            } => f
                .debug_struct("TopicStartLoaded")
                .field("channel_id", channel_id)
                .field("topic_len", &topic.len())
                .field("messages", &messages.len())
                .finish(),
            Self::TopicStartFailed {
                channel_id,
                topic,
                error,
            } => f
                .debug_struct("TopicStartFailed")
                .field("channel_id", channel_id)
                .field("topic_len", &topic.len())
                .field("error", error)
                .finish(),
            Self::SendFinished { local_id, result } => f
                .debug_struct("SendFinished")
                .field("local_id", local_id)
                .field("result", result)
                .finish(),
            Self::SentLookedUp { local_id, result } => f
                .debug_struct("SentLookedUp")
                .field("local_id", local_id)
                .field("result", result)
                .finish(),
            Self::ReplyFinished { result, .. } => f
                .debug_struct("ReplyFinished")
                .field("result", result)
                .finish_non_exhaustive(),
            Self::RawMessageLoaded { message_id, result } => f
                .debug_struct("RawMessageLoaded")
                .field("message_id", message_id)
                .field("result", &RedactedResult(result, "raw_content_len"))
                .finish(),
            Self::MessageLocated { message_id, result } => f
                .debug_struct("MessageLocated")
                .field("message_id", message_id)
                .field("found", &result.is_ok())
                .finish(),
            Self::EditMessageFinished { message_id, result } => f
                .debug_struct("EditMessageFinished")
                .field("message_id", message_id)
                .field("result", result)
                .finish(),
            Self::DeleteMessageFinished { message_id, result } => f
                .debug_struct("DeleteMessageFinished")
                .field("message_id", message_id)
                .field("result", result)
                .finish(),
            Self::ReactionFinished { message_id, result } => f
                .debug_struct("ReactionFinished")
                .field("message_id", message_id)
                .field("result", result)
                .finish(),
            Self::AvatarUpdated { uploaded, result } => f
                .debug_struct("AvatarUpdated")
                .field("uploaded", uploaded)
                .field("has_avatar", &result.as_ref().map(Option::is_some))
                .finish(),
            Self::PresenceEnabledUpdated { enabled, result } => f
                .debug_struct("PresenceEnabledUpdated")
                .field("enabled", enabled)
                .field("result", result)
                .finish(),
            Self::StatusUpdated { status, result } => f
                .debug_struct("StatusUpdated")
                .field("status", status)
                .field("result", result)
                .finish(),
            Self::FlagsUpdated {
                message_ids,
                op,
                flag,
                result,
            } => f
                .debug_struct("FlagsUpdated")
                .field("messages", &message_ids.len())
                .field("op", op)
                .field("flag", flag)
                .field("result", result)
                .finish(),
            Self::TopicVisibilityUpdated {
                channel_id,
                topic,
                previous_policy,
                result,
            } => f
                .debug_struct("TopicVisibilityUpdated")
                .field("channel_id", channel_id)
                .field("topic_len", &topic.len())
                .field("previous_policy", previous_policy)
                .field("result", result)
                .finish(),
            Self::ChannelSubscriptionFinished {
                channel_id,
                subscribed,
                result,
            } => f
                .debug_struct("ChannelSubscriptionFinished")
                .field("channel_id", channel_id)
                .field("subscribed", subscribed)
                .field("result", result)
                .finish(),
            Self::ChannelMuteUpdated {
                channel_id,
                previous_muted,
                result,
            } => f
                .debug_struct("ChannelMuteUpdated")
                .field("channel_id", channel_id)
                .field("previous_muted", previous_muted)
                .field("result", result)
                .finish(),
            Self::ChannelColorUpdated {
                channel_id,
                previous_color,
                result,
            } => f
                .debug_struct("ChannelColorUpdated")
                .field("channel_id", channel_id)
                .field("previous_color", previous_color)
                .field("result", result)
                .finish(),
            Self::SubmessagePosted { message_id, result } => f
                .debug_struct("SubmessagePosted")
                .field("message_id", message_id)
                .field("result", result)
                .finish(),
            Self::ReminderCreated { deliver_at, result } => f
                .debug_struct("ReminderCreated")
                .field("deliver_at", deliver_at)
                .field("result", result)
                .finish(),
            Self::ScheduledMessageCreated {
                draft_key,
                deliver_at,
                result,
            } => f
                .debug_struct("ScheduledMessageCreated")
                .field("draft_key", &RedactedDraftKey(draft_key))
                .field("deliver_at", deliver_at)
                .field("result", result)
                .finish(),
        }
    }
}

#[cfg(test)]
mod tests {
    use zapi::{MessageDestination, NarrowTerm, TypingOp};

    use super::*;

    #[test]
    fn is_read_classifies_fetches_and_writes() {
        let query = GetMessagesQuery::newest(Vec::new(), 10);
        assert!(
            AccountRequest::FetchHistory {
                conversation: ConversationKey::channel_topic(ChannelId(1), "t"),
                query: query.clone(),
            }
            .is_read()
        );
        assert!(
            AccountRequest::FetchFeed {
                view: ActiveView::CombinedFeed,
                generation: 1,
                query: query.clone(),
            }
            .is_read()
        );
        assert!(AccountRequest::FetchRecentDms { query }.is_read());
        assert!(
            AccountRequest::FetchChannelTopics {
                channel_id: ChannelId(1),
                allow_empty_topic_name: true,
            }
            .is_read()
        );
        assert!(!AccountRequest::ResetAvatar.is_read());
        assert!(
            !AccountRequest::DeleteMessage {
                message_id: MessageId(1),
            }
            .is_read()
        );
    }

    #[test]
    fn into_failure_preserves_correlation_and_cut_off_semantics() {
        let send = AccountRequest::SendMessage {
            request: SendMessageRequest {
                to: MessageDestination::Channel {
                    channel_id: 3,
                    topic: "secret".to_owned(),
                },
                content: "secret body".to_owned(),
                queue_id: None,
                local_id: Some("l1".to_owned()),
                read_by_sender: Some(true),
                idempotency_key: None,
            },
        };
        assert_eq!(
            send.into_failure("boom".to_owned(), false),
            Some(AccountResponse::SendFinished {
                local_id: "l1".to_owned(),
                result: Err(SendFailure::NotSent {
                    error: "boom".to_owned(),
                    retry_after_secs: None,
                }),
            })
        );
        assert_eq!(
            send.into_failure("cut".to_owned(), true),
            Some(AccountResponse::SendFinished {
                local_id: "l1".to_owned(),
                result: Err(SendFailure::Unknown {
                    error: "cut".to_owned(),
                }),
            })
        );

        let narrow = AccountRequest::MarkFlagsForNarrow {
            message_ids: vec![MessageId(10), MessageId(11)],
            request: FlagsForNarrowRequest {
                anchor: Anchor::Oldest,
                include_anchor: true,
                num_before: 0,
                num_after: 50,
                narrow: vec![NarrowTerm::search("secret")],
                op: FlagOp::Add,
                flag: "read".to_owned(),
            },
        };
        assert_eq!(
            narrow.into_failure("offline".to_owned(), false),
            Some(AccountResponse::FlagsUpdated {
                message_ids: vec![MessageId(10), MessageId(11)],
                op: FlagOp::Add,
                flag: "read".to_owned(),
                result: Err("offline".to_owned()),
            })
        );

        let typing = AccountRequest::SetTyping {
            request: TypingRequest {
                op: TypingOp::Start,
                to: MessageDestination::Direct { user_ids: vec![2] },
            },
        };
        assert_eq!(typing.into_failure("offline".to_owned(), false), None);

        assert_eq!(
            AccountRequest::ResetAvatar.into_offline_failure("fetch", "write"),
            Some(AccountResponse::AvatarUpdated {
                uploaded: false,
                result: Err(AvatarError::Offline),
            })
        );

        let hide = AccountRequest::SetPresenceEnabled { enabled: false };
        let status = AccountRequest::SetStatus {
            status: UserStatus::default(),
        };
        assert!(!hide.is_read() && !status.is_read());
        assert_eq!(
            hide.into_offline_failure("fetch", "write"),
            Some(AccountResponse::PresenceEnabledUpdated {
                enabled: false,
                result: Err(OwnUpdateError::Offline),
            })
        );
        assert_eq!(
            status.into_failure("cut".to_owned(), true),
            Some(AccountResponse::StatusUpdated {
                status: UserStatus::default(),
                result: Err(OwnUpdateError::Request("cut".to_owned())),
            })
        );
    }

    #[test]
    fn debug_redacts_secrets() {
        let req = AccountRequest::UpdateUserTopic {
            channel_id: ChannelId(3),
            topic: "super-secret-topic".to_owned(),
            policy: VisibilityPolicy::Muted,
            previous_policy: VisibilityPolicy::None,
        };
        let resp = AccountResponse::RawMessageLoaded {
            message_id: MessageId(7),
            result: Ok("super-secret-markdown".to_owned()),
        };
        let avatar = AccountResponse::AvatarUpdated {
            uploaded: true,
            result: Ok(Some("https://chat.zune.test/secret-avatar.png".to_owned())),
        };
        let out = format!("{req:?} {resp:?} {avatar:?}");
        assert!(!out.contains("super-secret"), "{out}");
        assert!(!out.contains("secret-avatar"), "{out}");
        assert!(out.contains("topic_len: 18"), "{out}");
        assert!(out.contains("raw_content_len: 21"), "{out}");
        assert!(out.contains("has_avatar: Ok(true)"), "{out}");
    }
}
