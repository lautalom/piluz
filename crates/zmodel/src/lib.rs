//! Pure Piluz state and reducers.
//!
//! No network, filesystem, async runtime, UI, or clock access: time arrives as
//! [`ModelInput::Tick`], and every side effect leaves as an [`Effect`] for `app` to run. The one
//! thing not derived from the inputs is the random UUIDs that name a submitted message.

mod all_orgs;
mod ids;
mod narrow;
mod outbox;
mod pages;
mod pending;
mod reduce;
mod state;
mod unread;
mod widget;

pub use all_orgs::{ALL_ORGS_SEARCH_LIMIT, ALL_ORGS_SERVER_LIMIT, AllOrgSearch};
pub use ids::{
    AccountId, ChannelId, ConversationKey, DraftKey, DraftText, MessageId, RedactedDraftKey,
    SendState, UserId, VisibilityPolicy,
};
pub use narrow::{CachedMessage, LocalFilter, ParsedSearch, RowCondition, parse_search_query};
pub use outbox::{
    OutboxEntry, OutboxError, OutboxState, SendFailure, SentLookup, next_outbox_retry,
};
pub use pages::HistoryPage;
pub use reduce::{
    CachedMessagesLoaded, ConnectionChanged, DraftLoaded, Effect, HISTORY_PAGE, HistoryLoaded,
    LocalMessageUpdate, ModelInput, QueueReset, SendFinished, SidebarChange, TopicsLoaded,
    UiAction, reduce, reply_request,
};
pub use state::{
    AccountState, ActiveView, AppState, AvatarError, AvatarUpdateState, ChannelSummary,
    ConnectionState, CrossOrgHit, CustomEmoji, DEFAULT_MAX_AVATAR_FILE_SIZE_MIB,
    DEFAULT_MAX_FILE_UPLOAD_SIZE_MIB, DEFAULT_PRESENCE_OFFLINE_THRESHOLD_SECS,
    DEFAULT_TYPING_EXPIRY_MS, DEFAULT_TYPING_STARTED_WAIT_MS, DEFAULT_TYPING_STOPPED_WAIT_MS,
    DmPreview, DmSummary, EditMessageState, MESSAGE_WINDOW_CAPACITY, MessageView, MessageWindow,
    OutgoingTypingState, PresenceStatus, ReactionView, ServerSearch, TopicSummary, TypingEntry,
    UploadState, UserPresence, UserSummary, conversation_of, custom_realm_icon, dm_preview_snippet,
};
pub use unread::{InboxEntry, UnreadTracker};
pub use widget::{
    PollOptionView, PollView, TodoTaskView, TodoView, WidgetView, replay_submessages,
};

/// Errors from model validation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ModelError {
    #[error("invalid visibility policy value {0}")]
    InvalidVisibilityPolicy(u8),
}
