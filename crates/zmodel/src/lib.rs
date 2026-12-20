//! Pure Zune state and reducers.
//!
//! No network, filesystem, async runtime, UI, or clock access: time arrives as
//! [`ModelInput::Tick`], and every side effect leaves as an [`Effect`] for `app` to run.

mod ids;
mod reduce;
mod state;
mod unread;

pub use ids::{
    AccountId, ChannelId, ConversationKey, DraftKey, DraftText, MessageId, SendState, UserId,
    VisibilityPolicy,
};
pub use reduce::{
    DraftLoaded, Effect, HISTORY_PAGE, HistoryLoaded, ModelInput, QueueReset, SendFinished,
    UiAction, reduce,
};
pub use state::{
    AccountState, AppState, ChannelSummary, ConnectionState, MESSAGE_WINDOW_CAPACITY, MessageView,
    MessageWindow, TopicSummary, UserSummary, conversation_of,
};
pub use unread::UnreadTracker;

/// Errors from model validation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ModelError {
    #[error("invalid visibility policy value {0}")]
    InvalidVisibilityPolicy(u8),
}
