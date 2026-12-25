//! Per-Account local storage (ADR 0002).
//!
//! Each Account gets `<data_dir>/accounts/<account_id>.sqlite3` in WAL mode and a media cache
//! under `<data_dir>/media/<account_id>/`. A small non-secret `<data_dir>/accounts.json` lists
//! the Accounts. API keys and passwords are never written here; they live in the OS keychain.
//!
//! On Unix `accounts/` and `media/` are 0700 and every file Piluz writes is 0600. Opening or
//! saving also tightens the ones an older version left readable. A data directory that Piluz
//! creates is 0700 too. One that was already there keeps its mode until Piluz opens it with
//! `accounts.json`, `accounts/`, or `media/` in it.

mod index;
mod media;
mod private;
mod sha256;
mod sidebar;
mod store;
mod writer;

use std::path::{Path, PathBuf};

use std::fmt;

use zmodel::{
    AccountId, ChannelId, ChannelSummary, MessageId, TopicSummary, UserId, UserSummary,
    VisibilityPolicy,
};

pub use index::{AccountIndex, AccountIndexEntry};
pub use media::{DEFAULT_MEDIA_CAPACITY_BYTES, MediaCache};
pub use sha256::{sha256, sha256_hex};
pub use store::{
    AccountStore, CACHE_SIZE_KIB, DRAFT_DEBOUNCE, SCHEMA_VERSION, SNAPSHOT_DEBOUNCE, StoredMessage,
    StoredSubmessage,
};

/// Errors from the store.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("{0}")]
    Sqlite(SqliteError),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    /// Account IDs name files, so only ASCII letters, digits, `-`, and `_` are accepted.
    #[error("invalid account id")]
    InvalidAccountId,
    /// The ID belongs to another Organization or user, so its files and keychain entry do too.
    #[error("account id already belongs to another account")]
    AccountIdCollision,
    /// A newer Piluz wrote this database.
    #[error("database schema version {found} is newer than the supported version {supported}")]
    UnsupportedSchema { found: u32, supported: u32 },
    #[error("database refused WAL mode (journal_mode = {0})")]
    WalUnavailable(String),
    #[error("migration to schema version {version} failed: {source}")]
    Migration {
        version: u32,
        #[source]
        source: SqliteError,
    },
    #[error("writer thread stopped")]
    WriterGone,
}

impl From<rusqlite::Error> for StoreError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Sqlite(err.into())
    }
}

/// The kind and code of a [`rusqlite::Error`], without its text. That text can hold the
/// database path, and with it the home directory, or the search terms of a failed query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SqliteError(SqliteErrorKind);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SqliteErrorKind {
    /// SQLite returned an extended result code.
    Sqlite(rusqlite::ErrorCode, i32),
    /// `rusqlite` failed before or after calling SQLite.
    Client(&'static str),
}

impl From<rusqlite::Error> for SqliteError {
    fn from(err: rusqlite::Error) -> Self {
        use rusqlite::Error as E;
        Self(match err {
            E::SqliteFailure(e, _) | E::SqlInputError { error: e, .. } => {
                SqliteErrorKind::Sqlite(e.code, e.extended_code.get())
            }
            E::FromSqlConversionFailure(..) => SqliteErrorKind::Client("FromSqlConversionFailure"),
            E::IntegralValueOutOfRange(..) => SqliteErrorKind::Client("IntegralValueOutOfRange"),
            E::InvalidColumnType(..) => SqliteErrorKind::Client("InvalidColumnType"),
            E::InvalidPath(_) => SqliteErrorKind::Client("InvalidPath"),
            E::NulError(_) => SqliteErrorKind::Client("NulError"),
            E::QueryReturnedNoRows => SqliteErrorKind::Client("QueryReturnedNoRows"),
            _ => SqliteErrorKind::Client("Other"),
        })
    }
}

impl fmt::Display for SqliteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            SqliteErrorKind::Sqlite(kind, code) => {
                write!(f, "sqlite error: {kind:?} (code {code})")
            }
            SqliteErrorKind::Client(kind) => write!(f, "sqlite error: {kind}"),
        }
    }
}

impl std::error::Error for SqliteError {}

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
    Ok(data_dir
        .join(private::ACCOUNTS_DIR)
        .join(format!("{name}.sqlite3")))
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

    #[test]
    fn a_failed_open_never_names_the_path() -> Result<(), std::io::Error> {
        let path = "/tmp/sekret-home-path/missing/db.sqlite3";
        // rusqlite's own text does, on Unix and Windows alike.
        let raw = rusqlite::Connection::open(path).err();
        assert!(
            raw.as_ref()
                .is_some_and(|e| e.to_string().contains("sekret-home-path"))
        );
        let from_missing_dir = raw.map(StoreError::from);

        // The same through `AccountStore::open`, with a directory where the database should be.
        let dir = tempfile::Builder::new()
            .prefix("sekret-home-path")
            .tempdir()?;
        let from_store = AccountStore::open(dir.path()).err();

        for err in [from_missing_dir, from_store] {
            let Some(err) = err else {
                return Err(std::io::Error::other("the open succeeded"));
            };
            assert!(matches!(err, StoreError::Sqlite(_)), "{err:?}");
            // Windows has its own extended code for a directory.
            let text = err.to_string();
            assert!(
                text.starts_with("sqlite error: CannotOpen (code "),
                "{text}"
            );
            assert!(!format!("{err:?}").contains("sekret-home-path"), "{err:?}");
            assert!(std::error::Error::source(&err).is_none());
        }
        Ok(())
    }

    #[test]
    fn sqlite_errors_show_only_their_kind_and_code() {
        let failure = rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(14),
            Some("unable to open database file: /home/sekret/db".to_owned()),
        );
        let bad_path = rusqlite::Error::InvalidPath("/home/sekret/db".into());
        for (err, shown) in [
            (failure, "sqlite error: CannotOpen (code 14)"),
            (bad_path, "sqlite error: InvalidPath"),
        ] {
            let migration = StoreError::Migration {
                version: 4,
                source: err.into(),
            };
            assert_eq!(
                migration.to_string(),
                format!("migration to schema version 4 failed: {shown}")
            );
            assert!(!format!("{migration:?}").contains("sekret"));
        }
    }
}
