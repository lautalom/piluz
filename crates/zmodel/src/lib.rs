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
mod prefs;
mod reduce;
mod rpc;
mod state;
mod topic_starts;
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
pub use prefs::{
    AvatarCharacter, AvatarColor, AvatarShape, BackgroundError, BackgroundStrength,
    BackgroundStyle, COMPACT_TOPIC_NAME_DEFAULT, COMPACT_TOPIC_NAME_MAX_WIDTH,
    COMPACT_TOPIC_NAME_MIN_WIDTH, ChannelIndicatorStyle, ChannelMarker, FONT_SIZE_DEFAULT,
    FONT_SIZE_MAX, FONT_SIZE_MIN, FONT_SIZE_STEP, PANE_MAX_WIDTH, PANE_MIN_WIDTH, PresetAvatar,
    SIDEBAR_SECTION_FONT_SIZE_DEFAULT, SIDEBAR_SECTION_FONT_SIZE_MAX,
    SIDEBAR_SECTION_FONT_SIZE_MIN, SIDEBAR_SECTION_FONT_SIZE_STEP, ThemeMode, ThemePreset,
    UpdateFrequency, UpdateMode, UserPreferences, normalize_hex_color,
};
pub use reduce::{
    AccountSignedIn, CachedMessagesLoaded, ConnectionChanged, DraftLoaded, Effect, HISTORY_PAGE,
    LocalMessageUpdate, ModelInput, QueueReset, SidebarChange, UiAction, reduce, reply_request,
};
pub use rpc::{AccountRequest, AccountResponse, history_before_id};
pub use state::{
    AccountState, ActiveView, AppState, AvatarError, AvatarUpdateState, ChannelSummary,
    ConnectionState, CrossOrgHit, CustomEmoji, DEFAULT_MAX_AVATAR_FILE_SIZE_MIB,
    DEFAULT_MAX_FILE_UPLOAD_SIZE_MIB, DEFAULT_PRESENCE_OFFLINE_THRESHOLD_SECS,
    DEFAULT_TYPING_EXPIRY_MS, DEFAULT_TYPING_STARTED_WAIT_MS, DEFAULT_TYPING_STOPPED_WAIT_MS,
    DeleteError, DeleteFailure, DmInboxFlags, DmPreview, DmSummary, EditMessageState,
    LinkedMessage, MESSAGE_WINDOW_CAPACITY, MessageView, MessageWindow, OutgoingTypingState,
    OwnUpdateError, OwnUpdateState, PresenceStatus, ReactionView, ServerSearch, StatusEmoji,
    TopicSummary, TypingEntry, UploadState, UserPresence, UserStatus, UserSummary, WriteError,
    conversation_of, custom_realm_icon, dm_preview_snippet, feed_conversation_key,
};
pub use topic_starts::{TopicStart, TopicStarts};
pub use unread::{InboxEntry, UnreadTracker};
pub use widget::{
    PollOptionView, PollView, TodoTaskView, TodoView, WidgetView, replay_submessages,
};
pub use zapi::MAX_STATUS_TEXT_CHARS;

/// Errors from model validation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ModelError {
    #[error("invalid visibility policy value {0}")]
    InvalidVisibilityPolicy(u8),
}
