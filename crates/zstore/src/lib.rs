//! Per-Account local storage (ADR 0002).
//!
//! Each Account gets `<data_dir>/accounts/<account_id>.sqlite3` in WAL mode and a media cache
//! under `<data_dir>/media/<account_id>/`. A small non-secret `<data_dir>/accounts.json` lists
//! the Accounts. API keys and passwords are never written here; they live in the OS keychain.

mod index;
mod media;
mod store;

use std::path::{Path, PathBuf};

use std::fmt;

use zmodel::{
    AccountId, ChannelId, ChannelSummary, MessageId, TopicSummary, UserId, UserSummary,
    VisibilityPolicy,
};

pub use index::{AccountIndex, AccountIndexEntry};
pub use media::{DEFAULT_MEDIA_CAPACITY_BYTES, MediaCache};
pub use store::{
    AccountStore, CACHE_SIZE_KIB, DRAFT_DEBOUNCE, SCHEMA_VERSION, StoredMessage, StoredSubmessage,
};

/// Errors from the store.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    /// Account IDs name files, so only ASCII letters, digits, `-`, and `_` are accepted.
    #[error("invalid account id")]
    InvalidAccountId,
    #[error("database refused WAL mode (journal_mode = {0})")]
    WalUnavailable(String),
    #[error("migration to schema version {version} failed: {source}")]
    Migration {
        version: u32,
        #[source]
        source: rusqlite::Error,
    },
    #[error("draft writer thread stopped")]
    WriterGone,
}

/// A cached Direct Message conversation with the newest message ID seen in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedDmConversation {
    pub user_ids: Vec<UserId>,
    pub max_message_id: MessageId,
}

/// Everything the sidebar needs to render before the first network call.
#[derive(Clone, PartialEq, Eq)]
pub struct SidebarSnapshot {
    pub realm_name: String,
    pub user_id: Option<UserId>,
    pub feature_level: u32,
    pub users: Vec<UserSummary>,
    pub channels: Vec<ChannelSummary>,
    pub topics: Vec<(ChannelId, Vec<TopicSummary>)>,
    pub user_topics: Vec<(ChannelId, String, VisibilityPolicy)>,
    pub dm_conversations: Vec<CachedDmConversation>,
    /// Active and deactivated custom emoji.
    pub custom_emoji: Vec<zmodel::CustomEmoji>,
}

/// `Debug` prints counts only, never the realm, user, channel, topic, or emoji names
/// or emoji URLs.
impl fmt::Debug for SidebarSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SidebarSnapshot")
            .field("user_id", &self.user_id)
            .field("feature_level", &self.feature_level)
            .field("users", &self.users.len())
            .field("channels", &self.channels.len())
            .field("topic_channels", &self.topics.len())
            .field("user_topics", &self.user_topics.len())
            .field("dm_conversations", &self.dm_conversations.len())
            .field("custom_emoji", &self.custom_emoji.len())
            .finish_non_exhaustive()
    }
}

/// Size and health figures for one Account database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreStats {
    pub schema_version: u32,
    pub journal_mode: String,
    pub message_count: u64,
    pub draft_count: u64,
    pub page_count: u64,
    pub page_size: u64,
}

impl StoreStats {
    pub fn database_bytes(&self) -> u64 {
        self.page_count.saturating_mul(self.page_size)
    }
}

pub(crate) fn validate_account_id(id: &AccountId) -> Result<&str, StoreError> {
    let s = id.as_str();
    let ok = !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if ok {
        Ok(s)
    } else {
        Err(StoreError::InvalidAccountId)
    }
}

/// `<data_dir>/accounts/<account_id>.sqlite3`.
pub fn account_db_path(data_dir: &Path, id: &AccountId) -> Result<PathBuf, StoreError> {
    let name = validate_account_id(id)?;
    Ok(data_dir.join("accounts").join(format!("{name}.sqlite3")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_ids_cannot_escape_the_data_dir() {
        let dir = Path::new("/data");
        assert!(account_db_path(dir, &AccountId("../etc".to_owned())).is_err());
        assert!(account_db_path(dir, &AccountId(String::new())).is_err());
        assert!(account_db_path(dir, &AccountId("a/b".to_owned())).is_err());
        assert!(matches!(
            account_db_path(dir, &AccountId("acct_1-x".to_owned())),
            Ok(p) if p == Path::new("/data/accounts/acct_1-x.sqlite3")
        ));
    }
}
