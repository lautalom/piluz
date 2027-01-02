//! Application and per-Account state.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use zapi::{
    DisplayRecipient, MessageDto, ReactionDto, RealmEmojiDto, RegisterResponse, SubmessageDto,
    SubscriptionDto, UserDto, UserPresenceDto, UserStatusDto,
};
use zrender::RenderDoc;

use crate::outbox::Now;
use crate::pages::{HistoryPage, PageFetches};
use crate::pending::PendingWrites;
use crate::topic_starts::TopicStarts;
use crate::{
    AccountId, ChannelId, ConversationKey, DraftKey, DraftText, MessageId, OutboxEntry, SendState,
    UnreadTracker, UserId, VisibilityPolicy, WidgetView, replay_submessages,
};

/// Messages kept in memory for the open Conversation. Older ones stay in `zstore`.
pub const MESSAGE_WINDOW_CAPACITY: usize = 400;

/// Typing indicator lifetime when `/register` does not send
/// `server_typing_started_expiry_period_milliseconds`. Zulip's default is 15 seconds.
pub const DEFAULT_TYPING_EXPIRY_MS: u64 = 15_000;

/// Upload limit when `/register` does not send `max_file_upload_size_mib`.
pub const DEFAULT_MAX_FILE_UPLOAD_SIZE_MIB: u64 = 25;

pub const DEFAULT_MAX_AVATAR_FILE_SIZE_MIB: u64 = 5;

/// Minimum gap between repeated typing `start` notifications when `/register` does not send
/// `server_typing_started_wait_period_milliseconds`. Zulip's default is 10 seconds.
pub const DEFAULT_TYPING_STARTED_WAIT_MS: u64 = 10_000;

/// Idle time after the last composer edit before a typing `stop` is sent, when `/register`
/// does not send `server_typing_stopped_wait_period_milliseconds`. Zulip's default is 5
/// seconds.
pub const DEFAULT_TYPING_STOPPED_WAIT_MS: u64 = 5_000;

/// How old a presence timestamp may be before the user counts as offline, when `/register` does
/// not send `server_presence_offline_threshold_seconds`. Zulip's default is 200 seconds.
pub const DEFAULT_PRESENCE_OFFLINE_THRESHOLD_SECS: u64 = 200;

/// Bounds for the server's `server_presence_offline_threshold_seconds`.
const PRESENCE_OFFLINE_THRESHOLD_SECS: std::ops::RangeInclusive<u64> = 30..=3600;

/// The last second of the year 9999. No sane server clock is past it.
const MAX_SERVER_TIME_SECS: f64 = 253_402_300_799.0;

/// Longest [`DmPreview::preview_text`] in Unicode scalar values, without the ellipsis.
const DM_PREVIEW_CHARS: usize = 160;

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

/// Whether a user is around, from [`AccountState::presence_status`]. The order is the one lists
/// sort by: online first.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum PresenceStatus {
    Online,
    Idle,
    #[default]
    Offline,
}

/// When a user was last seen, in seconds since the epoch by the server's clock.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserPresence {
    /// The last time one of the user's clients reported activity.
    pub active_timestamp: Option<i64>,
    /// The last time one of the user's clients was connected, idle or not.
    pub idle_timestamp: Option<i64>,
}

impl UserPresence {
    /// Keeps the later of each timestamp, so that reports may arrive in any order.
    pub fn merge(&mut self, other: UserPresence) {
        self.active_timestamp = self.active_timestamp.max(other.active_timestamp);
        self.idle_timestamp = self.idle_timestamp.max(other.idle_timestamp);
    }
}

impl From<UserPresenceDto> for UserPresence {
    fn from(dto: UserPresenceDto) -> Self {
        Self {
            active_timestamp: dto.active_timestamp,
            idle_timestamp: dto.idle_timestamp,
        }
    }
}

/// A `server_timestamp` in whole seconds. `None` when it is not finite, negative, or absurdly
/// late.
pub(crate) fn server_time_secs(timestamp: f64) -> Option<i64> {
    // The range excludes NaN and makes the cast exact but for the fraction.
    (0.0..=MAX_SERVER_TIME_SECS)
        .contains(&timestamp)
        .then_some(timestamp as i64)
}

/// [`AppState::now_ms`] in whole seconds.
fn whole_secs(now_ms: u64) -> i64 {
    i64::try_from(now_ms / 1000).unwrap_or(i64::MAX)
}

/// The server's clock at `now_ms`, `offset` seconds away from [`AppState::now_ms`].
pub(crate) fn server_now_secs(offset: i64, now_ms: u64) -> i64 {
    whole_secs(now_ms).saturating_add(offset)
}

/// The Organization's icon URL if somebody uploaded that icon, from the `url` and `source` the
/// server sent. `source` is `U` for an upload and `G` for a Gravatar image generated from the
/// Organization's email address. Without a `source`, a URL on gravatar.com counts as generated.
pub fn custom_realm_icon(url: Option<&str>, source: Option<&str>) -> Option<String> {
    let url = url.map(str::trim).filter(|url| !url.is_empty())?;
    let uploaded = match source.map(str::trim).filter(|source| !source.is_empty()) {
        Some(source) => source == "U",
        None => !zapi::is_gravatar_url(url),
    };
    uploaded.then(|| url.to_owned())
}

/// Whether `url` is a server-generated avatar URL (Gravatar or `/static/` default image).
fn is_generated_avatar_url(url: &str) -> bool {
    let trimmed = url.trim();
    if zapi::is_gravatar_url(trimmed) || trimmed.starts_with("/static/") {
        return true;
    }
    if let Some((_, rest)) = trimmed.split_once("://")
        && let Some(slash) = rest.find('/')
    {
        return rest[slash..].starts_with("/static/");
    }
    false
}

/// Whether the current user's avatar (`url`, `source`) is an uploaded picture rather than a
/// server-generated one (Gravatar `"G"`, Jdenticon `"J"`, or `/static/` default).
pub(crate) fn is_custom_avatar(url: Option<&str>, source: Option<&str>) -> bool {
    let Some(url) = url.map(str::trim).filter(|url| !url.is_empty()) else {
        return false;
    };
    match source.map(str::trim).filter(|source| !source.is_empty()) {
        Some(source) => source == "U",
        None => !is_generated_avatar_url(url),
    }
}

/// Drops blank or Gravatar URLs for the current user while keeping uploaded and non-Gravatar
/// server URLs (such as Jdenticon or `/static/` defaults) so they can draw when no preset is set.
fn retained_own_avatar_url(url: Option<String>) -> Option<String> {
    url.filter(|url| !url.trim().is_empty() && !zapi::is_gravatar_url(url))
}

/// `Debug` says whether there is an avatar, never its URL.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserSummary {
    pub id: UserId,
    pub full_name: String,
    pub is_bot: bool,
    /// Listed in `realm_users`. False for deactivated users, system bots, and users known only
    /// from a message.
    #[serde(default = "default_true")]
    pub is_active: bool,
    /// As sent by the server, so usually relative to the Organization URL; see
    /// [`AccountState::resolve_user_avatar_url`]. `None` when the server sent none, which it does
    /// for Gravatar users, and for users read from the cache or known only from a message.
    #[serde(default)]
    pub avatar_url: Option<String>,
}

impl fmt::Debug for UserSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UserSummary")
            .field("id", &self.id)
            .field("full_name", &self.full_name)
            .field("is_bot", &self.is_bot)
            .field("is_active", &self.is_active)
            .field("has_avatar", &self.avatar_url.is_some())
            .finish()
    }
}

fn default_true() -> bool {
    true
}

impl UserSummary {
    pub(crate) fn from_dto(dto: &UserDto, is_active: bool) -> Self {
        Self {
            id: UserId(dto.user_id),
            full_name: dto.full_name.clone(),
            is_bot: dto.is_bot,
            is_active,
            avatar_url: dto.avatar_url.clone(),
        }
    }
}

/// A Channel the user can see. `Debug` prints the length of the description.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelSummary {
    pub id: ChannelId,
    pub name: String,
    /// False also for an archived Channel, which keeps it out of the sidebar and the
    /// autocomplete. See [`AccountState::archived_channels`].
    pub subscribed: bool,
    pub muted: bool,
    pub pinned: bool,
    pub color: Option<String>,
    /// The Markdown source. The cache does not hold it, so it is empty until `/register`.
    #[serde(default)]
    pub description: String,
    /// The Channel is private. Like `description`, not in the cache.
    #[serde(default)]
    pub invite_only: bool,
}

impl fmt::Debug for ChannelSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChannelSummary")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("subscribed", &self.subscribed)
            .field("muted", &self.muted)
            .field("pinned", &self.pinned)
            .field("color", &self.color)
            .field("description_len", &self.description.len())
            .field("invite_only", &self.invite_only)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TopicSummary {
    pub name: String,
    pub max_message_id: MessageId,
}

/// Local-only Inbox state for Direct Message conversations (not synced to Zulip).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DmInboxFlags {
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub pinned: BTreeSet<ConversationKey>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub archived: BTreeSet<ConversationKey>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub muted: BTreeSet<ConversationKey>,
}

impl DmInboxFlags {
    /// Sets or clears whether `key` is pinned. Returns whether the state changed.
    pub fn set_pinned(&mut self, key: ConversationKey, pinned: bool) -> bool {
        if pinned {
            self.pinned.insert(key)
        } else {
            self.pinned.remove(&key)
        }
    }

    /// Sets or clears whether `key` is archived. Returns whether the state changed.
    pub fn set_archived(&mut self, key: ConversationKey, archived: bool) -> bool {
        if archived {
            self.archived.insert(key)
        } else {
            self.archived.remove(&key)
        }
    }

    /// Sets or clears whether `key` is muted. Returns whether the state changed.
    pub fn set_muted(&mut self, key: ConversationKey, muted: bool) -> bool {
        if muted {
            self.muted.insert(key)
        } else {
            self.muted.remove(&key)
        }
    }
}

/// One Direct Message Conversation in the sidebar list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DmSummary {
    pub key: ConversationKey,
    pub max_message_id: MessageId,
    /// The newest message known, for the Direct Message list. `None` until one is loaded, and
    /// after it was deleted.
    #[serde(default)]
    pub preview: Option<DmPreview>,
}

/// The newest known message of a Direct Message Conversation, shortened for a list row. `Debug`
/// omits the sender's name and the text.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DmPreview {
    pub message_id: MessageId,
    pub sender_id: UserId,
    pub sender_name: String,
    /// From [`dm_preview_snippet`]. Empty for a message without text, such as a lone image.
    pub preview_text: String,
    /// Seconds since the epoch.
    pub timestamp: i64,
}

impl fmt::Debug for DmPreview {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DmPreview")
            .field("message_id", &self.message_id)
            .field("sender_id", &self.sender_id)
            .field("timestamp", &self.timestamp)
            .field("preview_len", &self.preview_text.len())
            .finish()
    }
}

impl From<&MessageView> for DmPreview {
    fn from(view: &MessageView) -> Self {
        Self {
            message_id: view.id,
            sender_id: view.sender_id,
            sender_name: view.sender_name.clone(),
            preview_text: dm_preview_snippet(&view.body.plain_text()),
            timestamp: view.timestamp,
        }
    }
}

/// `plain_text` on one line, with every run of whitespace made a single space. Longer text ends
/// after 160 Unicode scalar values with `…`.
pub fn dm_preview_snippet(plain_text: &str) -> String {
    let text = plain_text.split_whitespace().collect::<Vec<_>>().join(" ");
    match text.char_indices().nth(DM_PREVIEW_CHARS) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text,
    }
}

/// One emoji on a message with everyone who reacted with it. Reactions group by
/// `(reaction_type, emoji_code)`; `emoji_name` is the name from the first reaction seen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReactionView {
    pub emoji_name: String,
    pub emoji_code: String,
    pub reaction_type: String,
    /// Sorted ascending and deduplicated.
    pub user_ids: Vec<UserId>,
}

/// A user typing in a Conversation, shown until `expires_at_ms` unless renewed or stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TypingEntry {
    pub user_id: UserId,
    pub expires_at_ms: u64,
}

/// A custom emoji of the Organization. Deactivated ones are kept because old messages and
/// reactions still show them. `Debug` omits `source_url`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomEmoji {
    pub id: String,
    pub name: String,
    pub source_url: String,
    #[serde(default)]
    pub deactivated: bool,
}

impl fmt::Debug for CustomEmoji {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            id,
            name,
            source_url,
            deactivated,
        } = self;
        f.debug_struct("CustomEmoji")
            .field("id", id)
            .field("name", name)
            .field("has_source_url", &!source_url.is_empty())
            .field("deactivated", deactivated)
            .finish()
    }
}

impl From<RealmEmojiDto> for CustomEmoji {
    fn from(dto: RealmEmojiDto) -> Self {
        Self {
            id: dto.id,
            name: dto.name,
            source_url: dto.source_url,
            deactivated: dto.deactivated,
        }
    }
}

/// The message being edited. `Debug` omits the content and the error text.
#[derive(Clone, PartialEq, Eq)]
pub struct EditMessageState {
    pub message_id: MessageId,
    /// Waiting for the Markdown source from the server.
    pub loading: bool,
    /// The Markdown source arrived. Until then `content` is not the message's text, so edits and
    /// saves are refused.
    pub loaded: bool,
    /// Waiting for the server to accept the edit.
    pub saving: bool,
    pub content: DraftText,
    pub error: Option<String>,
}

impl fmt::Debug for EditMessageState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EditMessageState")
            .field("message_id", &self.message_id)
            .field("loading", &self.loading)
            .field("loaded", &self.loaded)
            .field("saving", &self.saving)
            .field("content", &"[REDACTED]")
            .field("has_error", &self.error.is_some())
            .finish()
    }
}

/// State of the composer's file upload.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum UploadState {
    #[default]
    Idle,
    Uploading,
    Failed {
        reason: String,
    },
}

/// State of the last change to the current user's profile picture.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum AvatarUpdateState {
    #[default]
    Idle,
    /// A file is being read or uploaded, or the picture is being removed.
    Updating,
    /// Stays until the next change starts.
    Failed(AvatarError),
}

/// A user's status: a short text, an emoji, or both. The default is no status. `Debug` prints the
/// length of the text and whether there is an emoji.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct UserStatus {
    pub text: String,
    pub emoji: Option<StatusEmoji>,
}

/// The emoji of a [`UserStatus`], in Zulip's terms. `Debug` prints nothing of it.
#[derive(Clone, PartialEq, Eq)]
pub struct StatusEmoji {
    pub name: String,
    pub code: String,
    /// `unicode_emoji`, `realm_emoji`, or `zulip_extra_emoji`.
    pub reaction_type: String,
}

impl UserStatus {
    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && self.emoji.is_none()
    }
}

impl fmt::Debug for UserStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UserStatus")
            .field("text_len", &self.text.len())
            .field("has_emoji", &self.emoji.is_some())
            .finish()
    }
}

impl fmt::Debug for StatusEmoji {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("StatusEmoji(..)")
    }
}

impl From<UserStatusDto> for UserStatus {
    fn from(dto: UserStatusDto) -> Self {
        Self {
            text: dto.status_text,
            emoji: (!dto.emoji_name.is_empty()).then_some(StatusEmoji {
                name: dto.emoji_name,
                code: dto.emoji_code,
                reaction_type: dto.reaction_type,
            }),
        }
    }
}

impl From<UserStatus> for UserStatusDto {
    fn from(status: UserStatus) -> Self {
        let (emoji_name, emoji_code, reaction_type) = status
            .emoji
            .map(|e| (e.name, e.code, e.reaction_type))
            .unwrap_or_default();
        Self {
            status_text: status.text,
            emoji_name,
            emoji_code,
            reaction_type,
        }
    }
}

/// State of the last change to something the user shows others about themselves: whether they are
/// online, or their status. The value in [`AccountState`] stays the server's until it accepts the
/// change, so that nobody is told they are invisible while others still see them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum OwnUpdateState<T> {
    #[default]
    Idle,
    /// The server was asked for this value.
    Updating(T),
    /// Stays until the next change starts, or the server names the value.
    Failed(OwnUpdateError),
}

/// Why the change did not happen. The views word it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnUpdateError {
    /// There is no connection to the server.
    Offline,
    /// The request failed. The text has nothing of the status in it.
    Request(String),
}

impl<T: PartialEq> OwnUpdateState<T> {
    /// Applies the answer to the request for `asked` to `value`. It changes nothing when the
    /// server has named the value since: that is newer than the request, even one whose answer was
    /// lost.
    pub(crate) fn finish(&mut self, value: &mut T, asked: T, result: Result<(), OwnUpdateError>) {
        let waiting = matches!(self, Self::Updating(v) if *v == asked);
        match result {
            Ok(()) if waiting => {
                *value = asked;
                *self = Self::Idle;
            }
            Err(error) if waiting => *self = Self::Failed(error),
            Ok(()) | Err(_) => {}
        }
    }
}

/// Why the profile picture did not change. The views word it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AvatarError {
    /// There is no connection to the server.
    Offline,
    /// The file is gone, is not a regular file, or may not be read.
    Unreadable,
    /// The file is over the size limit.
    TooLarge,
    /// The file is not an image in a format the server takes.
    Unsupported,
    /// The request failed. The text names no URL or file.
    Request(String),
}

/// The server's answer to a delete that failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeleteFailure {
    /// The message is deleted already, or the user can no longer see it.
    Gone,
    /// The message is there and the server refused to delete it. `sent_at` is when it was sent,
    /// in seconds since the epoch. `channel` is `None` for a Direct Message.
    Refused {
        sent_at: Option<i64>,
        sender: Option<UserId>,
        channel: Option<ChannelId>,
    },
    /// The server refused, and asking for the message to find out why failed too.
    Unexplained,
    /// The request failed for another reason. The text names no URL or file.
    Request(String),
}

/// Why the server did not delete a message. The views word it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteError {
    /// The message is deleted already, or the user can no longer see it.
    Gone,
    /// The Organization's time limit for deleting it has passed.
    TooLate,
    /// The user may not delete it.
    NotAllowed,
    /// Its Channel is archived, and nothing in it can be deleted.
    Archived,
    /// The server refused and the reason is unknown.
    Unexplained,
}

/// The failed write the banner shows. One value, so the newest failure replaces the one before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteError {
    /// A delete the server turned down.
    Delete(DeleteError),
    /// A delete that failed for another reason, as text that names no URL or file.
    DeleteFailed(String),
    /// Any other failure, as text that names no URL or file.
    Other(String),
}

impl WriteError {
    /// The text of an [`WriteError::Other`]. The views word the rest.
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Other(text) => Some(text),
            Self::Delete(_) | Self::DeleteFailed(_) => None,
        }
    }
}

/// The Conversation this client last told the server the user is typing in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutgoingTypingState {
    pub conversation: ConversationKey,
    /// When the last `start` notification was sent.
    pub last_sent_ms: u64,
    /// When the user last changed the Draft.
    pub last_edited_ms: u64,
}

mod arc_render_doc {
    use std::sync::Arc;

    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use zrender::RenderDoc;

    pub fn serialize<S: Serializer>(doc: &Arc<RenderDoc>, s: S) -> Result<S::Ok, S::Error> {
        doc.as_ref().serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Arc<RenderDoc>, D::Error> {
        RenderDoc::deserialize(d).map(Arc::new)
    }
}

/// A message prepared for display. `Debug` omits the body, sender name, flags, reaction
/// emoji, and submessage content.
#[derive(Clone, Serialize, Deserialize)]
pub struct MessageView {
    pub id: MessageId,
    pub sender_id: UserId,
    pub sender_name: String,
    pub timestamp: i64,
    pub conversation: ConversationKey,
    #[serde(with = "arc_render_doc")]
    pub body: Arc<RenderDoc>,
    /// Sorted and deduplicated.
    pub flags: Vec<String>,
    /// Poll or todo state replayed from `submessages`.
    pub widget: Option<WidgetView>,
    /// Seconds since the epoch of the last content edit; `None` if never edited.
    pub last_edit_timestamp: Option<i64>,
    /// Sorted by `(reaction_type, emoji_code)`.
    pub reactions: Vec<ReactionView>,
    /// Sorted by `id` and deduplicated.
    pub submessages: Vec<SubmessageDto>,
}

impl PartialEq for MessageView {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.sender_id == other.sender_id
            && self.sender_name == other.sender_name
            && self.timestamp == other.timestamp
            && self.conversation == other.conversation
            && (Arc::ptr_eq(&self.body, &other.body) || self.body == other.body)
            && self.flags == other.flags
            && self.widget == other.widget
            && self.last_edit_timestamp == other.last_edit_timestamp
            && self.reactions == other.reactions
            && self.submessages == other.submessages
    }
}

impl Eq for MessageView {}

impl fmt::Debug for MessageView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MessageView")
            .field("id", &self.id)
            .field("sender_id", &self.sender_id)
            .field("timestamp", &self.timestamp)
            .field("last_edit_timestamp", &self.last_edit_timestamp)
            .field("blocks", &self.body.blocks.len())
            .field("flags_len", &self.flags.len())
            .field("reactions_len", &self.reactions.len())
            .field("has_widget", &self.widget.is_some())
            .finish_non_exhaustive()
    }
}

impl MessageView {
    /// Builds a view, rendering the HTML body against `realm_url`. Returns `None` when the
    /// message's Conversation cannot be determined.
    pub fn from_dto(dto: &MessageDto, realm_url: &str) -> Option<Self> {
        let mut submessages = dto.submessages.clone();
        submessages.sort_by_key(|s| s.id);
        submessages.dedup_by_key(|s| s.id);
        let mut view = Self {
            id: MessageId(dto.id),
            sender_id: UserId(dto.sender_id),
            sender_name: dto.sender_full_name.clone(),
            timestamp: dto.timestamp,
            conversation: conversation_of(dto)?,
            body: Arc::new(zrender::parse_zulip_html(&dto.content, realm_url)),
            flags: normalize_flags(dto.flags.clone()),
            widget: replay_submessages(&submessages),
            last_edit_timestamp: dto.last_edit_timestamp,
            reactions: Vec::new(),
            submessages,
        };
        for r in &dto.reactions {
            view.add_reaction_dto(r);
        }
        Some(view)
    }

    fn add_reaction_dto(&mut self, r: &ReactionDto) {
        self.add_reaction(
            &r.reaction_type,
            &r.emoji_code,
            &r.emoji_name,
            UserId(r.user_id),
        );
    }

    fn reaction_index(&self, reaction_type: &str, emoji_code: &str) -> Result<usize, usize> {
        self.reactions.binary_search_by(|r| {
            (r.reaction_type.as_str(), r.emoji_code.as_str()).cmp(&(reaction_type, emoji_code))
        })
    }

    /// Records `user_id` reacting with an emoji. Adding the same reaction twice is a no-op.
    pub fn add_reaction(
        &mut self,
        reaction_type: &str,
        emoji_code: &str,
        emoji_name: &str,
        user_id: UserId,
    ) {
        let i = match self.reaction_index(reaction_type, emoji_code) {
            Ok(i) => i,
            Err(i) => {
                self.reactions.insert(
                    i,
                    ReactionView {
                        emoji_name: emoji_name.to_owned(),
                        emoji_code: emoji_code.to_owned(),
                        reaction_type: reaction_type.to_owned(),
                        user_ids: Vec::new(),
                    },
                );
                i
            }
        };
        let users = &mut self.reactions[i].user_ids;
        if let Err(pos) = users.binary_search(&user_id) {
            users.insert(pos, user_id);
        }
    }

    /// Removes `user_id`'s reaction, dropping the emoji when nobody else used it.
    pub fn remove_reaction(&mut self, reaction_type: &str, emoji_code: &str, user_id: UserId) {
        let Ok(i) = self.reaction_index(reaction_type, emoji_code) else {
            return;
        };
        let users = &mut self.reactions[i].user_ids;
        if let Ok(pos) = users.binary_search(&user_id) {
            users.remove(pos);
        }
        if users.is_empty() {
            self.reactions.remove(i);
        }
    }

    /// Adds a widget submessage and replays the widget. A submessage whose `id` is already
    /// present is ignored.
    pub fn apply_submessage(&mut self, sub: SubmessageDto) {
        if let Err(i) = self.submessages.binary_search_by_key(&sub.id, |s| s.id) {
            self.submessages.insert(i, sub);
            self.widget = replay_submessages(&self.submessages);
        }
    }

    /// Sets or clears one flag, keeping `flags` sorted and deduplicated.
    pub fn set_flag(&mut self, flag: &str, add: bool) {
        match (self.flags.binary_search_by(|f| f.as_str().cmp(flag)), add) {
            (Err(i), true) => self.flags.insert(i, flag.to_owned()),
            (Ok(i), false) => {
                self.flags.remove(i);
            }
            _ => {}
        }
    }

    pub fn has_flag(&self, flag: &str) -> bool {
        self.flags.iter().any(|f| f == flag)
    }
}

/// Sorts and deduplicates a message's flags.
pub(crate) fn normalize_flags(mut flags: Vec<String>) -> Vec<String> {
    flags.sort();
    flags.dedup();
    flags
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
///
/// A window waits for a resync after it is pointed at a Conversation ([`Self::reset`]) or
/// after the event queue is re-registered ([`Self::begin_resync`]). Until the newest history
/// page arrives ([`Self::finish_resync`]), it records live inserts and deletes so a history
/// response fetched before them can neither drop new messages nor bring back deleted ones.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageWindow {
    pub conversation: Option<ConversationKey>,
    messages: VecDeque<MessageView>,
    capacity: usize,
    awaiting_resync: bool,
    found_oldest: bool,
    live_since_resync: BTreeSet<MessageId>,
    deleted_since_resync: BTreeSet<MessageId>,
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
            awaiting_resync: false,
            found_oldest: false,
            live_since_resync: BTreeSet::new(),
            deleted_since_resync: BTreeSet::new(),
        }
    }

    /// Clears the window and points it at `conversation`, then waits for its history.
    pub fn reset(&mut self, conversation: Option<ConversationKey>) {
        self.awaiting_resync = conversation.is_some();
        self.conversation = conversation;
        self.found_oldest = false;
        self.messages.clear();
        self.live_since_resync.clear();
        self.deleted_since_resync.clear();
    }

    /// Clears the window and points it at `conversation`, for an older page that may stop short
    /// of the newest messages. No newest page is awaited.
    pub fn reset_detached(&mut self, conversation: ConversationKey) {
        self.reset(Some(conversation));
        self.awaiting_resync = false;
    }

    /// Starts waiting for fresh history after a queue re-registration. The current messages
    /// stay on screen until [`Self::finish_resync`] replaces them, and so does what
    /// [`Self::found_oldest`] says about them.
    pub fn begin_resync(&mut self) {
        self.awaiting_resync = self.conversation.is_some();
        self.live_since_resync.clear();
        self.deleted_since_resync.clear();
    }

    pub fn is_awaiting_resync(&self) -> bool {
        self.awaiting_resync
    }

    /// Whether the window starts at the first message of its Conversation, so there is nothing
    /// older to load.
    pub fn found_oldest(&self) -> bool {
        self.found_oldest
    }

    /// Records whether the window starts at the first message of its Conversation. Trimming the
    /// oldest messages for capacity sets it back to false.
    pub fn set_found_oldest(&mut self, found_oldest: bool) {
        self.found_oldest = found_oldest;
    }

    /// Records a live message event for this window's Conversation, or a move into it. No-op
    /// unless awaiting a resync.
    pub fn note_live_insert(&mut self, id: MessageId) {
        if self.awaiting_resync {
            self.deleted_since_resync.remove(&id);
            self.live_since_resync.insert(id);
        }
    }

    /// Records a live deletion, or a move out of this Conversation. No-op unless awaiting a
    /// resync.
    pub fn note_live_delete(&mut self, id: MessageId) {
        if self.awaiting_resync {
            self.live_since_resync.remove(&id);
            self.deleted_since_resync.insert(id);
        }
    }

    pub fn is_deleted_since_resync(&self, id: MessageId) -> bool {
        self.deleted_since_resync.contains(&id)
    }

    /// Replaces the window with the newest history page `views`, keeping messages that
    /// arrived live after the resync began and dropping ones deleted since. Views of other
    /// Conversations are ignored. `found_oldest` says that the page starts at the first message
    /// of the Conversation. Returns the live message IDs that were kept although `views` lacked
    /// them, ascending.
    pub fn finish_resync(&mut self, views: Vec<MessageView>, found_oldest: bool) -> Vec<MessageId> {
        let mut merged: BTreeMap<MessageId, MessageView> = views
            .into_iter()
            .filter(|v| self.conversation.as_ref() == Some(&v.conversation))
            .filter(|v| !self.deleted_since_resync.contains(&v.id))
            .map(|v| (v.id, v))
            .collect();
        let mut keep_live = Vec::new();
        for id in &self.live_since_resync {
            if merged.contains_key(id) {
                continue;
            }
            if let Some(view) = self.get(*id) {
                merged.insert(*id, view.clone());
                keep_live.push(*id);
            }
        }
        let skip = merged.len().saturating_sub(self.capacity);
        self.messages = merged.into_values().skip(skip).collect();
        let oldest = self.messages.front().map(|m| m.id);
        keep_live.retain(|id| oldest.is_some_and(|o| *id >= o));
        self.awaiting_resync = false;
        self.found_oldest = found_oldest && skip == 0;
        self.live_since_resync.clear();
        self.deleted_since_resync.clear();
        keep_live
    }

    /// Inserts or replaces a message of this window's Conversation, keeping ID order and
    /// dropping the oldest messages past capacity. Messages from other Conversations are
    /// ignored.
    pub fn upsert(&mut self, view: MessageView) {
        if self.conversation.as_ref() != Some(&view.conversation) {
            return;
        }
        self.insert(view);
        while self.messages.len() > self.capacity {
            self.messages.pop_front();
            self.found_oldest = false;
        }
    }

    /// Inserts or replaces older messages of this window's Conversation, dropping the newest
    /// past capacity so that paging back always gets further. Returns whether any were
    /// dropped, which leaves the window detached from the live edge.
    pub fn insert_older(&mut self, views: Vec<MessageView>) -> bool {
        for view in views {
            if self.conversation.as_ref() == Some(&view.conversation) {
                self.insert(view);
            }
        }
        let dropped = self.messages.len() > self.capacity;
        self.messages.truncate(self.capacity);
        dropped
    }

    fn insert(&mut self, view: MessageView) {
        match self.messages.binary_search_by_key(&view.id, |m| m.id) {
            Ok(i) => self.messages[i] = view,
            Err(i) => self.messages.insert(i, view),
        }
    }

    /// Removes the messages with an ID in `[min_id, before_id)` that `keep` refuses. `None`
    /// leaves the lower end open.
    pub fn retain_range(
        &mut self,
        min_id: Option<MessageId>,
        before_id: MessageId,
        keep: impl Fn(MessageId) -> bool,
    ) {
        self.messages
            .retain(|m| m.id >= before_id || min_id.is_some_and(|min| m.id < min) || keep(m.id));
    }

    /// The smallest and the largest message ID in the window.
    pub fn id_range(&self) -> Option<(MessageId, MessageId)> {
        Some((self.messages.front()?.id, self.messages.back()?.id))
    }

    pub fn remove(&mut self, id: MessageId) {
        if let Ok(i) = self.messages.binary_search_by_key(&id, |m| m.id) {
            self.messages.remove(i);
        }
    }

    pub fn contains(&self, id: MessageId) -> bool {
        self.messages.binary_search_by_key(&id, |m| m.id).is_ok()
    }

    pub fn get(&self, id: MessageId) -> Option<&MessageView> {
        let i = self.messages.binary_search_by_key(&id, |m| m.id).ok()?;
        self.messages.get(i)
    }

    pub fn get_mut(&mut self, id: MessageId) -> Option<&mut MessageView> {
        let i = self.messages.binary_search_by_key(&id, |m| m.id).ok()?;
        self.messages.get_mut(i)
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &MessageView> {
        self.messages.iter()
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut MessageView> {
        self.messages.iter_mut()
    }

    pub fn len(&self) -> usize {
        self.messages.len()
    }

    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }
}

/// What the main pane shows.
///
/// `Debug` prints the length of a search query, never its text.
#[derive(Clone, PartialEq, Eq)]
pub enum ActiveView {
    /// A Channel Topic. [`ActiveView::for_conversation`] picks the view of any Conversation.
    Conversation(ConversationKey),
    /// The Direct Message list next to the `selected` Direct Message, if any.
    Inbox {
        selected: Option<ConversationKey>,
    },
    /// Every Topic of a Channel, the one with the newest message first, each with its first
    /// message from [`AccountState::topic_starts`].
    Channel(ChannelId),
    /// Every message, newest last.
    CombinedFeed,
    /// Unread Conversations from [`UnreadTracker::inbox_entries`].
    Unread,
    Drafts,
    Starred,
    Mentions,
    /// Messages of this Account that match `query`.
    Search {
        query: String,
    },
    /// Messages of every Account that match `query`, in [`AccountState::all_org_hits`].
    AllOrganizationsSearch {
        query: String,
    },
}

impl ActiveView {
    /// The view that shows `conv`: the Inbox for a Direct Message, else the Conversation alone.
    pub fn for_conversation(conv: ConversationKey) -> Self {
        match conv {
            ConversationKey::DirectMessage(_) => ActiveView::Inbox {
                selected: Some(conv),
            },
            ConversationKey::ChannelTopic { .. } => ActiveView::Conversation(conv),
        }
    }

    /// The Conversation this view shows messages of.
    pub fn conversation(&self) -> Option<&ConversationKey> {
        match self {
            ActiveView::Conversation(conv) => Some(conv),
            ActiveView::Inbox { selected } => selected.as_ref(),
            _ => None,
        }
    }

    /// The query of a search, in one Organization or in all of them.
    pub fn search_query(&self) -> Option<&str> {
        match self {
            ActiveView::Search { query } | ActiveView::AllOrganizationsSearch { query } => {
                Some(query)
            }
            _ => None,
        }
    }
}

impl fmt::Debug for ActiveView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ActiveView::Conversation(conv) => f.debug_tuple("Conversation").field(conv).finish(),
            ActiveView::CombinedFeed => f.write_str("CombinedFeed"),
            ActiveView::Inbox { selected } => {
                f.debug_struct("Inbox").field("selected", selected).finish()
            }
            ActiveView::Channel(id) => f.debug_tuple("Channel").field(id).finish(),
            ActiveView::Unread => f.write_str("Unread"),
            ActiveView::Drafts => f.write_str("Drafts"),
            ActiveView::Starred => f.write_str("Starred"),
            ActiveView::Mentions => f.write_str("Mentions"),
            ActiveView::Search { query } => f
                .debug_struct("Search")
                .field("query_len", &query.len())
                .finish(),
            ActiveView::AllOrganizationsSearch { query } => f
                .debug_struct("AllOrganizationsSearch")
                .field("query_len", &query.len())
                .finish(),
        }
    }
}

/// One result of an all-Organizations search. Two servers can use the same message, user, and
/// Channel IDs, so the IDs in `message` mean something only together with `account_id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrossOrgHit {
    pub account_id: AccountId,
    pub message: MessageView,
}

impl CrossOrgHit {
    pub(crate) fn key(&self) -> (AccountId, MessageId) {
        (self.account_id.clone(), self.message.id)
    }

    /// What results are sorted by, the newest being the greatest.
    pub(crate) fn order(&self) -> (i64, MessageId, &AccountId) {
        (self.message.timestamp, self.message.id, &self.account_id)
    }
}

/// What the server of one Organization has said to an all-Organizations search.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerSearch {
    /// Not asked yet, because the Account is not connected. It is asked once it is.
    Offline,
    /// Asked, with the answer on its way.
    Waiting,
    /// Its matches are among the results, or nothing there can match.
    Done,
    /// It refused the search or did not answer. It is asked again on the next change to
    /// [`ConnectionState::Connected`].
    Failed,
}

impl ServerSearch {
    /// Whether the results of this Organization are cached messages only.
    pub fn uses_cache(self) -> bool {
        matches!(self, Self::Offline | Self::Failed)
    }
}

/// A message a link named, and the Conversation it was last known to be in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedMessage {
    pub conversation: ConversationKey,
    pub message_id: MessageId,
    /// The link asks for this message, not only for the Conversation that has it.
    pub at_message: bool,
    /// The server was asked where the message is now and has not answered.
    pub locating: bool,
}

/// Everything the client knows about one Account. `Debug` says whether there is a
/// `realm_icon_url` and leaves out the URL.
#[derive(Clone, PartialEq, Eq)]
pub struct AccountState {
    pub id: AccountId,
    /// Canonical Organization URL.
    pub realm_url: String,
    pub realm_name: String,
    /// The logo the Organization uploaded, as sent by the server, so usually relative to
    /// `realm_url`; see [`AccountState::resolved_realm_icon_url`]. `None` while the Organization
    /// has the generated Gravatar image, per [`custom_realm_icon`].
    pub realm_icon_url: Option<String>,
    pub user_id: Option<UserId>,
    pub feature_level: u32,
    pub connection: ConnectionState,
    pub last_event_id: Option<i64>,
    pub users: BTreeMap<UserId, UserSummary>,
    pub channels: BTreeMap<ChannelId, ChannelSummary>,
    /// Archived Channels, with whether the user is subscribed. Their entries in `channels` say
    /// `subscribed: false` until they are unarchived.
    pub archived_channels: BTreeMap<ChannelId, bool>,
    /// Known Topics per Channel, most recent first.
    pub topics: BTreeMap<ChannelId, Vec<TopicSummary>>,
    /// Direct Message Conversations, most recent first.
    pub dm_conversations: Vec<DmSummary>,
    pub unread: UnreadTracker,
    /// The [`ActiveView::conversation`] of `active_view`. Change both through
    /// [`AccountState::set_active_view`].
    pub active_conversation: Option<ConversationKey>,
    pub active_view: Option<ActiveView>,
    pub messages: MessageWindow,
    /// Paging back dropped the newest messages from `messages`, so new ones are not added to
    /// it. [`crate::UiAction::JumpToLatest`] returns to them.
    pub detached_from_live: bool,
    /// The message the last [`crate::UiAction::OpenMessage`] named, until another view is opened.
    pub linked: Option<LinkedMessage>,
    /// Why the last history fetch of the open Conversation failed. It stays until every page that
    /// failed has arrived.
    pub history_error: Option<String>,
    /// The pages of the open Conversation that failed. They are fetched again on the next change
    /// to [`ConnectionState::Connected`] or by [`crate::UiAction::RetryFailedFetches`].
    pub(crate) history_retry: Vec<HistoryPage>,
    /// The anchors of the older pages the user is waiting for: pressing "Load older" and retrying
    /// add one. When such a page no longer meets the window, one more fetch follows from the
    /// window's oldest message. That one is not added here.
    pub(crate) older_asked: BTreeSet<MessageId>,
    /// Messages of the feed views (Combined Feed, Starred, Mentions, Search), ascending by
    /// ID and capped at [`MESSAGE_WINDOW_CAPACITY`], newest kept.
    pub feed_messages: Vec<MessageView>,
    /// Results of [`ActiveView::AllOrganizationsSearch`], newest first. They are kept apart from
    /// `feed_messages`, which holds this Account's messages only.
    pub all_org_hits: Vec<CrossOrgHit>,
    /// The all-Organizations search has to read the caches again, and ask the servers it has not
    /// asked yet: a message in `all_org_hits` changed, or an Organization connected. That happens
    /// at once, or when this Account becomes the active one.
    pub all_org_search_stale: bool,
    /// Counts all-Organizations searches. An answer belongs to the current one only if it carries
    /// this number.
    pub all_org_generation: u64,
    /// The server of each Account in the current all-Organizations search. See
    /// [`AccountState::all_org_server`].
    pub all_org_servers: BTreeMap<AccountId, ServerSearch>,
    /// The results in `all_org_hits` that a server found. The cache may not find them by the query.
    pub(crate) all_org_found: BTreeSet<(AccountId, MessageId)>,
    /// Accounts whose cache the last all-Organizations search could not read.
    pub all_org_skipped: Vec<AccountId>,
    /// Waiting for the first page of the active feed view.
    pub feed_loading: bool,
    /// Waiting for an older page of the Combined Feed.
    pub feed_loading_older: bool,
    /// Whether the oldest fetched page of the active feed reached the start of the feed.
    pub feed_found_oldest: bool,
    /// Smallest raw message ID fetched so far for the active feed, used as the next `before_id`
    /// anchor even after duplicate older messages are pruned.
    pub feed_oldest_id: Option<MessageId>,
    /// Counts feed fetches. A page answers the current one only if it carries this number.
    pub feed_generation: u64,
    /// Why the last fetch of the active feed view failed. The feed is fetched again on the
    /// next change to [`ConnectionState::Connected`].
    pub feed_error: Option<String>,
    /// Channels whose Topic list could not be fetched, with the reason. They are fetched again
    /// on the next change to [`ConnectionState::Connected`].
    pub topics_errors: BTreeMap<ChannelId, String>,
    /// Channels whose Topic list is being fetched. The supervisor drops these fetches when it
    /// replaces its queue.
    pub(crate) topics_pending: BTreeSet<ChannelId>,
    /// The first messages of the Topics in [`ActiveView::Channel`].
    pub topic_starts: TopicStarts,
    /// The newest Direct Messages were asked for and have not arrived. When that fetch failed or
    /// was dropped, they are asked for again on the next change to
    /// [`ConnectionState::Connected`], by [`crate::UiAction::RetryFailedFetches`], or on the next
    /// queue.
    pub recent_dms_stale: bool,
    /// The Direct Messages whose newest cached message has not been read yet: a missing
    /// [`DmSummary::preview`] says nothing about the cache there. See
    /// [`AccountState::defer_dm_previews`].
    pub(crate) deferred_dm_previews: BTreeSet<ConversationKey>,
    /// Pages on their way and the events to replay over them.
    pub(crate) page_fetches: PageFetches,
    /// `feed_messages` holds offline search results from the local cache.
    pub search_is_local: bool,
    /// Messages deleted, or unstarred in the Starred view, while the feed was loading. The
    /// page that arrives next leaves them out, since it may predate the change.
    pub feed_dropped: BTreeSet<MessageId>,
    /// Every starred message, from `/register` and kept current by events.
    pub starred_ids: BTreeSet<MessageId>,
    /// Star changes the server has not confirmed yet. The value is whether the message was
    /// starred.
    pub(crate) star_writes: BTreeMap<MessageId, PendingWrites<bool>>,
    /// Topic visibility changes the server has not confirmed yet, by Channel and lowercased
    /// Topic.
    pub(crate) policy_writes: BTreeMap<(ChannelId, String), PendingWrites<VisibilityPolicy>>,
    /// Channel mute changes the server has not confirmed yet. The value is whether the Channel
    /// was muted.
    pub(crate) channel_mute_writes: BTreeMap<ChannelId, PendingWrites<bool>>,
    /// Channel color changes the server has not confirmed yet. The value is the Channel's previous
    /// color.
    pub(crate) channel_color_writes: BTreeMap<ChannelId, PendingWrites<Option<String>>>,
    /// Mark messages read as they are shown. Persisted per Account.
    pub auto_mark_read: bool,
    /// Local-only pin, archive, and mute flags for Direct Message conversations. Persisted per Account.
    pub dm_inbox_flags: DmInboxFlags,
    pub drafts: BTreeMap<DraftKey, DraftText>,
    /// Whether a message is on its way to the server, or why the last Draft could not be
    /// submitted. [`crate::reduce`] keeps it in step with `outbox`.
    pub send_state: SendState,
    /// Submitted messages that the server has not confirmed or whose own event has not come yet, in
    /// the order they are sent. Saved per Account.
    pub outbox: Vec<OutboxEntry>,
    /// The Draft that could not be submitted, and why.
    pub(crate) refused_draft: Option<(DraftKey, String)>,
    /// From `server_typing_started_expiry_period_milliseconds`, else
    /// [`DEFAULT_TYPING_EXPIRY_MS`].
    pub typing_expiry_ms: u64,
    /// Users typing per Conversation, each list sorted by `user_id`. Pruned on
    /// [`crate::ModelInput::Tick`] and cleared on queue re-registration.
    pub typing: BTreeMap<ConversationKey, Vec<TypingEntry>>,
    /// Custom emoji, active and deactivated, sorted by `(name, id)`. Change it through
    /// [`AccountState::set_custom_emoji`].
    pub custom_emoji: Vec<CustomEmoji>,
    pub max_file_upload_size_mib: u64,
    pub max_avatar_file_size_mib: u64,
    /// From `server_typing_started_wait_period_milliseconds`, else
    /// [`DEFAULT_TYPING_STARTED_WAIT_MS`].
    pub typing_started_wait_ms: u64,
    /// From `server_typing_stopped_wait_period_milliseconds`, else
    /// [`DEFAULT_TYPING_STOPPED_WAIT_MS`].
    pub typing_stopped_wait_ms: u64,
    /// Topic names typed for [`DraftKey::NewTopic`] Drafts. Empty names are removed.
    pub new_topic_names: BTreeMap<ChannelId, String>,
    /// Bumped whenever the model replaces, clears, or appends to a Draft on its own (a
    /// loaded Draft, a finished send, an uploaded file), so the composer knows to reload
    /// its text. Edits typed by the user never bump it.
    pub draft_revision: u64,
    /// Counts the new Topics opened because their first message was submitted, so that the view leaves
    /// the new-Topic composer even when the Topic was the open Conversation already.
    pub new_topics_opened: u64,
    pub editing: Option<EditMessageState>,
    pub upload_state: UploadState,
    pub upload_target_moved: Option<(DraftKey, DraftKey)>,
    /// Only administrators may change profile pictures: `realm_avatar_changes_disabled`, false
    /// until the server says otherwise.
    pub avatar_changes_disabled: bool,
    /// The current user's `avatar_source` from `/register` or `realm_user` events (`"U"` for an
    /// uploaded picture, `"G"` for Gravatar, `"J"` for Jdenticon).
    pub own_avatar_source: Option<String>,
    pub avatar_update_state: AvatarUpdateState,
    /// The last write that failed outside the composer and the edit box, shown until dismissed.
    pub write_error: Option<WriteError>,
    /// From `realm_message_content_delete_limit_seconds`. `None` without a limit.
    pub message_delete_limit_secs: Option<u64>,
    pub reminder_set_for: Option<i64>,
    pub scheduled_set_for: Option<i64>,
    /// In-flight `POST /scheduled_messages` requests by Draft key, holding the trimmed content sent.
    /// Prevents duplicate schedule/send submits and ensures a late `Ok` only clears unchanged text.
    pub pending_schedules: BTreeMap<DraftKey, String>,
    pub keeps_unread_until_view_changes: bool,
    /// Set while this client has told the server the user is typing.
    pub outgoing_typing: Option<OutgoingTypingState>,
    /// When each user was last seen. [`AccountState::presence_status`] interprets it.
    pub presence: BTreeMap<UserId, UserPresence>,
    /// From `server_presence_offline_threshold_seconds` within 30 to 3600, else
    /// [`DEFAULT_PRESENCE_OFFLINE_THRESHOLD_SECS`].
    pub presence_offline_threshold_secs: u64,
    /// The Organization turned presence off.
    pub presence_disabled: bool,
    /// The user shows others when they are around: `user_settings.presence_enabled`, true until
    /// the server says otherwise.
    pub user_presence_enabled: bool,
    /// The last change to `user_presence_enabled` from here.
    pub presence_update: OwnUpdateState<bool>,
    /// The current user's own status. Not cached, so it is empty until the first registration.
    pub own_status: UserStatus,
    /// The last change to `own_status` from here.
    pub status_update: OwnUpdateState<UserStatus>,
    /// The server's clock, in seconds since the epoch, minus `AppState::now_ms / 1000`, as of the
    /// last presence data that named the server's time. [`AppState::now_ms`] counts from the start
    /// of the app, so this is about the epoch time of that start. `None` until the server has
    /// named its time.
    pub server_clock_offset_secs: Option<i64>,
}

const REMINDERS_FEATURE_LEVEL: u32 = 381;

macro_rules! debug_struct_exhaustive {
    ($self:expr, $f:expr, $name:ident { $($field:ident $(=> $label:literal : $expr:expr)?),* $(,)? }) => {{
        let Self { $($field),* } = $self;
        let mut s = $f.debug_struct(stringify!($name));
        $(debug_struct_exhaustive!(@field s, $field $(=> $label : $expr)?);)*
        s.finish()
    }};
    (@field $s:expr, $field:ident) => {
        $s.field(stringify!($field), $field);
    };
    (@field $s:expr, $field:ident => $label:literal : $expr:expr) => {
        $s.field($label, &$expr);
    };
}

impl fmt::Debug for AccountState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        debug_struct_exhaustive!(self, f, AccountState {
            id,
            realm_url,
            realm_name,
            realm_icon_url => "has_realm_icon": realm_icon_url.is_some(),
            user_id,
            feature_level,
            connection,
            last_event_id,
            users,
            channels,
            archived_channels,
            topics,
            dm_conversations,
            unread,
            active_conversation,
            active_view,
            messages,
            detached_from_live,
            linked,
            history_error,
            history_retry,
            older_asked,
            feed_messages,
            all_org_hits,
            all_org_search_stale,
            all_org_generation,
            all_org_servers,
            all_org_found => "all_org_found": all_org_found.len(),
            all_org_skipped,
            feed_loading,
            feed_loading_older,
            feed_found_oldest,
            feed_oldest_id,
            feed_generation,
            feed_error,
            topics_errors,
            topics_pending,
            topic_starts,
            recent_dms_stale,
            deferred_dm_previews => "deferred_dm_previews": deferred_dm_previews.len(),
            page_fetches,
            search_is_local,
            feed_dropped,
            starred_ids,
            star_writes,
            policy_writes,
            channel_mute_writes,
            channel_color_writes,
            auto_mark_read,
            dm_inbox_flags,
            drafts,
            send_state,
            outbox,
            refused_draft => "refused_draft": refused_draft.is_some(),
            typing_expiry_ms,
            typing,
            custom_emoji,
            max_file_upload_size_mib,
            max_avatar_file_size_mib,
            typing_started_wait_ms,
            typing_stopped_wait_ms,
            new_topic_names,
            draft_revision,
            new_topics_opened,
            editing,
            upload_state,
            upload_target_moved => "upload_target_moved": upload_target_moved.is_some(),
            avatar_changes_disabled,
            own_avatar_source,
            avatar_update_state,
            write_error,
            message_delete_limit_secs,
            reminder_set_for,
            scheduled_set_for,
            pending_schedules => "pending_schedules_len": pending_schedules.len(),
            keeps_unread_until_view_changes,
            outgoing_typing,
            presence,
            presence_offline_threshold_secs,
            presence_disabled,
            user_presence_enabled,
            presence_update,
            own_status,
            status_update,
            server_clock_offset_secs,
        })
    }
}

impl AccountState {
    pub fn new(id: AccountId, realm_url: impl Into<String>) -> Self {
        Self {
            id,
            realm_url: realm_url.into(),
            realm_name: String::new(),
            realm_icon_url: None,
            user_id: None,
            feature_level: 0,
            connection: ConnectionState::Offline,
            last_event_id: None,
            users: BTreeMap::new(),
            channels: BTreeMap::new(),
            archived_channels: BTreeMap::new(),
            topics: BTreeMap::new(),
            dm_conversations: Vec::new(),
            unread: UnreadTracker::new(),
            active_conversation: None,
            active_view: None,
            messages: MessageWindow::default(),
            detached_from_live: false,
            linked: None,
            history_error: None,
            history_retry: Vec::new(),
            older_asked: BTreeSet::new(),
            feed_messages: Vec::new(),
            all_org_hits: Vec::new(),
            all_org_search_stale: false,
            all_org_generation: 0,
            all_org_servers: BTreeMap::new(),
            all_org_found: BTreeSet::new(),
            all_org_skipped: Vec::new(),
            feed_loading: false,
            feed_loading_older: false,
            feed_found_oldest: false,
            feed_oldest_id: None,
            feed_generation: 0,
            feed_error: None,
            topics_errors: BTreeMap::new(),
            topics_pending: BTreeSet::new(),
            topic_starts: TopicStarts::default(),
            recent_dms_stale: false,
            deferred_dm_previews: BTreeSet::new(),
            page_fetches: PageFetches::default(),
            search_is_local: false,
            feed_dropped: BTreeSet::new(),
            starred_ids: BTreeSet::new(),
            star_writes: BTreeMap::new(),
            policy_writes: BTreeMap::new(),
            channel_mute_writes: BTreeMap::new(),
            channel_color_writes: BTreeMap::new(),
            auto_mark_read: true,
            dm_inbox_flags: DmInboxFlags::default(),
            drafts: BTreeMap::new(),
            send_state: SendState::Idle,
            outbox: Vec::new(),
            refused_draft: None,
            typing_expiry_ms: DEFAULT_TYPING_EXPIRY_MS,
            typing: BTreeMap::new(),
            custom_emoji: Vec::new(),
            max_file_upload_size_mib: DEFAULT_MAX_FILE_UPLOAD_SIZE_MIB,
            max_avatar_file_size_mib: DEFAULT_MAX_AVATAR_FILE_SIZE_MIB,
            typing_started_wait_ms: DEFAULT_TYPING_STARTED_WAIT_MS,
            typing_stopped_wait_ms: DEFAULT_TYPING_STOPPED_WAIT_MS,
            new_topic_names: BTreeMap::new(),
            draft_revision: 0,
            new_topics_opened: 0,
            editing: None,
            upload_state: UploadState::Idle,
            upload_target_moved: None,
            avatar_changes_disabled: false,
            own_avatar_source: None,
            avatar_update_state: AvatarUpdateState::Idle,
            write_error: None,
            message_delete_limit_secs: None,
            reminder_set_for: None,
            scheduled_set_for: None,
            pending_schedules: BTreeMap::new(),
            keeps_unread_until_view_changes: false,
            outgoing_typing: None,
            presence: BTreeMap::new(),
            presence_offline_threshold_secs: DEFAULT_PRESENCE_OFFLINE_THRESHOLD_SECS,
            presence_disabled: false,
            user_presence_enabled: true,
            presence_update: OwnUpdateState::Idle,
            own_status: UserStatus::default(),
            status_update: OwnUpdateState::Idle,
            server_clock_offset_secs: None,
        }
    }

    pub fn supports_reminders(&self) -> bool {
        self.feature_level >= REMINDERS_FEATURE_LEVEL
    }

    /// The Organization's name, or the host of its URL until the server has sent a name.
    pub fn organization_name(&self) -> &str {
        if !self.realm_name.is_empty() {
            return &self.realm_name;
        }
        let url = self.realm_url.as_str();
        let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
        rest.split(['/', '?', '#']).next().unwrap_or(rest)
    }

    /// Switches the main pane, keeping `active_conversation` in step.
    pub fn set_active_view(&mut self, view: Option<ActiveView>) {
        self.active_conversation = view.as_ref().and_then(ActiveView::conversation).cloned();
        self.active_view = view;
    }

    /// Empties the feed for a new view or fetch.
    pub fn clear_feed(&mut self, loading: bool) {
        self.feed_messages.clear();
        self.all_org_hits.clear();
        self.all_org_servers.clear();
        self.all_org_found.clear();
        self.all_org_skipped.clear();
        self.feed_dropped.clear();
        self.feed_loading = loading;
        self.feed_loading_older = false;
        self.feed_found_oldest = false;
        self.feed_oldest_id = None;
        self.feed_error = None;
        self.search_is_local = false;
    }

    /// What the server of `account` has said to the all-Organizations search in this view.
    pub fn all_org_server(&self, account: &AccountId) -> ServerSearch {
        self.all_org_servers
            .get(account)
            .copied()
            .unwrap_or(ServerSearch::Offline)
    }

    pub(crate) fn awaits_all_org_servers(&self) -> bool {
        self.all_org_servers
            .values()
            .any(|s| *s == ServerSearch::Waiting)
    }

    /// Removes a message from the feed and, while a page is loading, keeps it out of that
    /// page.
    pub fn drop_from_feed(&mut self, id: MessageId) {
        self.feed_remove(id);
        if self.feed_loading || self.feed_loading_older {
            self.feed_dropped.insert(id);
        }
    }

    /// Fills the feed with a loaded page, leaving out messages dropped while it loaded. With
    /// `merge_live`, messages already in the feed are kept and win over page copies, as they
    /// arrived live after the fetch started.
    pub fn apply_feed_page(&mut self, page: Vec<MessageView>, merge_live: bool) {
        let mut views: Vec<MessageView> = page
            .into_iter()
            .filter(|v| !self.feed_dropped.contains(&v.id))
            .collect();
        if merge_live {
            views.append(&mut self.feed_messages);
        }
        self.set_feed(views);
        self.feed_oldest_id = self.feed_messages.first().map(|m| m.id);
        self.feed_dropped.clear();
        self.feed_loading = false;
        self.feed_loading_older = false;
        self.feed_error = None;
    }

    /// Merges an older Combined Feed page below the existing rows, keeping live copies when both
    /// hold an ID and preserving at least the newest message of every Conversation (even past
    /// [`MESSAGE_WINDOW_CAPACITY`], dropping redundant older duplicates first) plus any open edit.
    pub fn apply_older_feed_page(&mut self, page: Vec<MessageView>, found_oldest: bool) {
        let page_min = page.iter().map(|m| m.id).min();
        self.feed_oldest_id = match (self.feed_oldest_id, page_min) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let mut merged: BTreeMap<MessageId, MessageView> = page
            .into_iter()
            .filter(|v| !self.feed_dropped.contains(&v.id))
            .map(|v| (v.id, v))
            .collect();
        for v in self.feed_messages.drain(..) {
            merged.insert(v.id, v);
        }
        let keep_id = self.editing.as_ref().map(|e| e.message_id);
        self.feed_messages =
            cap_feed_keeping_conversations(merged.into_values().collect(), keep_id);
        self.feed_found_oldest = found_oldest;
        self.feed_dropped.clear();
        self.feed_loading_older = false;
        self.feed_error = None;
    }

    /// Inserts or replaces a feed message, keeping ID order. In the Combined Feed, redundant older
    /// posts are dropped before evicting the sole post of an older Conversation (or an open edit);
    /// distinct Conversations loaded in the open Combined Feed can therefore exceed
    /// [`MESSAGE_WINDOW_CAPACITY`].
    pub fn feed_upsert(&mut self, view: MessageView) {
        match self.feed_messages.binary_search_by_key(&view.id, |m| m.id) {
            Ok(i) => self.feed_messages[i] = view,
            Err(i) => self.feed_messages.insert(i, view),
        }
        if self.active_view == Some(ActiveView::CombinedFeed) {
            if self.feed_messages.len() > MESSAGE_WINDOW_CAPACITY {
                let keep_id = self.editing.as_ref().map(|e| e.message_id);
                let messages = std::mem::take(&mut self.feed_messages);
                self.feed_messages = cap_feed_keeping_conversations(messages, keep_id);
            }
        } else {
            let excess = self
                .feed_messages
                .len()
                .saturating_sub(MESSAGE_WINDOW_CAPACITY);
            self.feed_messages.drain(..excess);
        }
    }

    /// Replaces the feed with `views`, sorted, deduplicated, and capped.
    pub fn set_feed(&mut self, views: Vec<MessageView>) {
        let merged: BTreeMap<MessageId, MessageView> =
            views.into_iter().map(|v| (v.id, v)).collect();
        let skip = merged.len().saturating_sub(MESSAGE_WINDOW_CAPACITY);
        self.feed_messages = merged.into_values().skip(skip).collect();
    }
}

/// Normalizes a Topic name's case so messages in the same Channel Topic share one key.
pub fn feed_conversation_key(key: &ConversationKey) -> ConversationKey {
    match key {
        ConversationKey::ChannelTopic { channel_id, topic } => ConversationKey::ChannelTopic {
            channel_id: *channel_id,
            topic: topic.to_lowercase(),
        },
        dm @ ConversationKey::DirectMessage(_) => dm.clone(),
    }
}

/// Trims `messages` (sorted ascending by ID) to [`MESSAGE_WINDOW_CAPACITY`] when possible by
/// dropping redundant older posts from Conversations that already have a newer post, never
/// evicting the sole remaining post of a Conversation or `keep_id` (an open inline edit).
fn cap_feed_keeping_conversations(
    messages: Vec<MessageView>,
    keep_id: Option<MessageId>,
) -> Vec<MessageView> {
    if messages.len() <= MESSAGE_WINDOW_CAPACITY {
        return messages;
    }
    let mut seen = BTreeSet::new();
    let mut keep = vec![false; messages.len()];
    let mut kept = 0usize;
    for (i, m) in messages.iter().enumerate().rev() {
        if seen.insert(feed_conversation_key(&m.conversation)) || Some(m.id) == keep_id {
            keep[i] = true;
            kept += 1;
        }
    }
    for kept_flag in keep.iter_mut().rev() {
        if kept >= MESSAGE_WINDOW_CAPACITY {
            break;
        }
        if !*kept_flag {
            *kept_flag = true;
            kept += 1;
        }
    }
    messages
        .into_iter()
        .enumerate()
        .filter_map(|(i, m)| keep[i].then_some(m))
        .collect()
}

impl AccountState {
    pub fn feed_get(&self, id: MessageId) -> Option<&MessageView> {
        let i = self
            .feed_messages
            .binary_search_by_key(&id, |m| m.id)
            .ok()?;
        self.feed_messages.get(i)
    }

    pub fn feed_get_mut(&mut self, id: MessageId) -> Option<&mut MessageView> {
        let i = self
            .feed_messages
            .binary_search_by_key(&id, |m| m.id)
            .ok()?;
        self.feed_messages.get_mut(i)
    }

    pub fn feed_remove(&mut self, id: MessageId) {
        if let Ok(i) = self.feed_messages.binary_search_by_key(&id, |m| m.id) {
            self.feed_messages.remove(i);
        }
    }

    /// A message of this Account from the open Conversation, the feed, the first messages of a
    /// Channel's Topics, or the results of an all-Organizations search. Results from other Accounts
    /// are never returned.
    pub fn open_message(&self, id: MessageId) -> Option<&MessageView> {
        self.messages
            .get(id)
            .or_else(|| self.feed_get(id))
            .or_else(|| self.topic_starts.message(id))
            .or_else(|| {
                self.all_org_hits
                    .iter()
                    .find(|h| h.account_id == self.id && h.message.id == id)
                    .map(|h| &h.message)
            })
    }

    /// Runs `f` on every copy of this Account's message `id` that
    /// [`AccountState::open_message`] looks at.
    pub fn update_open_message(&mut self, id: MessageId, mut f: impl FnMut(&mut MessageView)) {
        if let Some(view) = self.messages.get_mut(id) {
            f(view);
        }
        if let Some(view) = self.feed_get_mut(id) {
            f(view);
        }
        for view in self.topic_starts.messages_mut().filter(|m| m.id == id) {
            f(view);
        }
        for hit in &mut self.all_org_hits {
            if hit.account_id == self.id && hit.message.id == id {
                f(&mut hit.message);
            }
        }
    }

    /// Users currently typing in `conv`, ascending.
    pub fn active_typers(&self, conv: &ConversationKey) -> Vec<UserId> {
        self.typing
            .get(conv)
            .map(|entries| entries.iter().map(|e| e.user_id).collect())
            .unwrap_or_default()
    }

    /// Whether `user_id` is around at `now_ms`, which has to be [`AppState::now_ms`]: the server's
    /// time is that clock plus `server_clock_offset_secs`.
    ///
    /// Everyone is offline while presence is disabled or the Account is not connected. Otherwise the
    /// current user is online, or offline while they hide their presence, whatever the server last
    /// reported about them, as in Zulip's web app. Everyone else is offline until the server has
    /// named its time. A timestamp counts while it is within `presence_offline_threshold_secs` of
    /// the server's time, on either side: one from further in the future is as wrong as an old one.
    pub fn presence_status(&self, user_id: UserId, now_ms: u64) -> PresenceStatus {
        if self.presence_disabled || self.connection != ConnectionState::Connected {
            return PresenceStatus::Offline;
        }
        if self.user_id == Some(user_id) {
            return if self.user_presence_enabled {
                PresenceStatus::Online
            } else {
                PresenceStatus::Offline
            };
        }
        let (Some(presence), Some(offset)) =
            (self.presence.get(&user_id), self.server_clock_offset_secs)
        else {
            return PresenceStatus::Offline;
        };
        let server_now = server_now_secs(offset, now_ms);
        let is_fresh = |timestamp: Option<i64>| {
            timestamp
                .is_some_and(|t| server_now.abs_diff(t) <= self.presence_offline_threshold_secs)
        };
        if is_fresh(presence.active_timestamp) {
            PresenceStatus::Online
        } else if is_fresh(presence.idle_timestamp) {
            PresenceStatus::Idle
        } else {
            PresenceStatus::Offline
        }
    }

    /// The server named the user's `presence_enabled`. A change still on its way is not waited for:
    /// another event follows if the server accepts it later.
    pub(crate) fn server_set_presence_enabled(&mut self, enabled: bool) {
        self.user_presence_enabled = enabled;
        self.presence_update = OwnUpdateState::Idle;
    }

    /// The server named the user's own status. See [`Self::server_set_presence_enabled`].
    pub(crate) fn server_set_own_status(&mut self, status: UserStatus) {
        self.own_status = status;
        self.status_update = OwnUpdateState::Idle;
    }

    /// Adds presence reports to what is known.
    pub(crate) fn merge_presence(
        &mut self,
        reports: impl IntoIterator<Item = (UserId, UserPresence)>,
    ) {
        for (user, report) in reports {
            self.presence.entry(user).or_default().merge(report);
        }
    }

    /// Learns how far the server's clock is from [`AppState::now_ms`], passed as `now_ms`. A
    /// missing time and one that cannot be right change nothing.
    pub(crate) fn note_server_time(&mut self, server_timestamp: Option<f64>, now_ms: u64) {
        if let Some(server_secs) = server_timestamp.and_then(server_time_secs) {
            self.server_clock_offset_secs = Some(server_secs.saturating_sub(whole_secs(now_ms)));
        }
    }

    /// The absolute URL of the Organization's logo. `None` without a logo and for a URL that
    /// [`zapi::resolve_realm_url`] refuses.
    pub fn resolved_realm_icon_url(&self) -> Option<String> {
        zapi::resolve_realm_url(&self.realm_url, self.realm_icon_url.as_deref()?)
    }

    /// The absolute URL of a user's avatar. `None` for unknown users, users without one, and URLs
    /// [`zapi::resolve_realm_url`] refuses.
    pub fn resolve_user_avatar_url(&self, user_id: UserId) -> Option<String> {
        let url = self.users.get(&user_id)?.avatar_url.as_deref()?;
        zapi::resolve_realm_url(&self.realm_url, url)
    }

    /// Whether the current user has a profile picture they uploaded, and not a generated one.
    pub fn has_custom_avatar(&self) -> bool {
        self.user_id
            .and_then(|id| self.users.get(&id))
            .is_some_and(|me| {
                is_custom_avatar(me.avatar_url.as_deref(), self.own_avatar_source.as_deref())
            })
    }

    /// Sets a user's avatar to `url` as the server sent it. For the current user a Gravatar image
    /// counts as none, while non-Gravatar generated URLs (Jdenticon, `/static/`) stay available
    /// when no local preset is selected.
    pub(crate) fn set_avatar(&mut self, user_id: UserId, url: Option<String>) {
        let url = if self.user_id == Some(user_id) {
            retained_own_avatar_url(url)
        } else {
            url
        };
        if let Some(user) = self.users.get_mut(&user_id) {
            user.avatar_url = url;
        }
    }

    /// The absolute avatar URLs of every known user.
    pub fn allowed_avatar_urls(&self) -> BTreeSet<String> {
        let Some(base) = zapi::parse_realm_url(&self.realm_url) else {
            return BTreeSet::new();
        };
        self.users
            .values()
            .filter_map(|u| zapi::resolve_realm_url_with_base(&base, u.avatar_url.as_deref()?))
            .collect()
    }

    /// Replaces queue-derived state with a fresh `/register` snapshot. Writes in flight lose
    /// their local effect and their undo: the snapshot says what the server has, and an event
    /// follows for each one it accepts. Presence is added to what is known, so clear it first
    /// when events were missed.
    pub fn apply_register(&mut self, reg: &RegisterResponse) {
        self.feature_level = reg.zulip_feature_level;
        self.last_event_id = Some(reg.last_event_id);
        if let Some(name) = &reg.realm_name {
            self.realm_name = name.clone();
        }
        let (icon, source) = (&reg.realm_icon_url, &reg.realm_icon_source);
        if icon.is_some() || source.is_some() {
            self.realm_icon_url = custom_realm_icon(icon.as_deref(), source.as_deref());
        }
        if let Some(id) = reg.user_id {
            self.user_id = Some(UserId(id));
        }
        if let Some(ms) = reg
            .server_typing_started_expiry_period_milliseconds
            .filter(|ms| *ms > 0)
        {
            self.typing_expiry_ms = ms;
        }
        if let Some(ms) = reg
            .server_typing_started_wait_period_milliseconds
            .filter(|ms| *ms > 0)
        {
            self.typing_started_wait_ms = ms;
        }
        if let Some(ms) = reg
            .server_typing_stopped_wait_period_milliseconds
            .filter(|ms| *ms > 0)
        {
            self.typing_stopped_wait_ms = ms;
        }
        if let Some(mib) = reg.max_file_upload_size_mib.filter(|n| *n > 0) {
            self.max_file_upload_size_mib = mib;
        }
        self.message_delete_limit_secs = reg.realm_message_content_delete_limit_seconds;
        if let Some(mib) = reg.max_avatar_file_size_mib.filter(|n| *n > 0) {
            self.max_avatar_file_size_mib = mib;
        }
        if let Some(emoji) = &reg.realm_emoji {
            self.set_custom_emoji(emoji.values().cloned().map(CustomEmoji::from).collect());
        }
        if let Some(secs) = reg.server_presence_offline_threshold_seconds {
            self.presence_offline_threshold_secs = secs.clamp(
                *PRESENCE_OFFLINE_THRESHOLD_SECS.start(),
                *PRESENCE_OFFLINE_THRESHOLD_SECS.end(),
            );
        }
        self.presence_disabled = reg.realm_presence_disabled.unwrap_or(false);
        self.avatar_changes_disabled = reg.realm_avatar_changes_disabled.unwrap_or(false);
        self.own_avatar_source = reg.avatar_source.clone();
        self.server_set_presence_enabled(
            reg.user_settings
                .as_ref()
                .and_then(|s| s.presence_enabled)
                .unwrap_or(true),
        );
        let statuses = reg.user_status.as_ref();
        let own_status = self
            .user_id
            .and_then(|me| statuses?.get(&me.0.to_string()).cloned())
            .unwrap_or_default();
        self.server_set_own_status(own_status.into());
        // Keys that are not user IDs come from servers that ignore `slim_presence`.
        self.merge_presence(
            reg.presences
                .iter()
                .flatten()
                .filter_map(|(id, dto)| Some((UserId(id.parse().ok()?), (*dto).into()))),
        );
        self.load_users(reg);
        self.load_channels(reg);
        let mut unread = UnreadTracker::new();
        for ch in self.channels.values().filter(|c| c.subscribed) {
            unread.set_channel_muted(ch.id, ch.muted);
        }
        for t in reg.user_topics.iter().flatten() {
            if let Ok(policy) = crate::VisibilityPolicy::try_from(t.visibility_policy) {
                unread.set_topic_policy(ChannelId(t.stream_id), &t.topic_name, policy);
            }
        }
        if let Some(snapshot) = &reg.unread_msgs {
            unread.load_snapshot(snapshot, self.user_id);
        }
        for id in self.archived_channels.keys() {
            unread.set_channel_archived(*id, true);
        }
        self.unread = unread;
        self.star_writes.clear();
        self.policy_writes.clear();
        self.channel_mute_writes.clear();
        self.channel_color_writes.clear();
        if let Some(starred) = &reg.starred_messages {
            self.starred_ids = starred.iter().copied().map(MessageId).collect();
        }
        self.load_dm_conversations(reg);
        self.connection = ConnectionState::Connected;
    }

    /// Rebuilds `users` when `realm_users` was sent. Otherwise adds the inactive users and
    /// system bots, leaving active users as they are.
    fn load_users(&mut self, reg: &RegisterResponse) {
        if reg.realm_users.is_some() {
            self.users.clear();
        }
        let inactive = reg.realm_non_active_users.iter().flatten();
        let bots = reg.cross_realm_bots.iter().flatten();
        let others = inactive
            .map(|u| UserSummary::from_dto(u, false))
            .chain(bots.map(|u| UserSummary {
                is_bot: true,
                ..UserSummary::from_dto(u, false)
            }));
        for user in others {
            if !self.users.get(&user.id).is_some_and(|u| u.is_active) {
                self.users.insert(user.id, user);
            }
        }
        for u in reg.realm_users.iter().flatten() {
            self.users
                .insert(UserId(u.user_id), UserSummary::from_dto(u, true));
        }
    }

    /// Rebuilds `channels` when `subscriptions` was sent, dropping the Topics of Channels the
    /// user is not subscribed to. Otherwise adds the other Channels, leaving subscribed ones
    /// as they are.
    fn load_channels(&mut self, reg: &RegisterResponse) {
        if reg.subscriptions.is_some() {
            self.channels.clear();
            self.archived_channels.clear();
        }
        let never = reg.never_subscribed.iter().flatten();
        let left = reg.unsubscribed.iter().flatten();
        let others = never
            .map(|s| (s, false))
            .chain(left.map(|s| (s, s.is_muted)));
        for (dto, muted) in others {
            if !self.is_subscribed(ChannelId(dto.stream_id)) {
                self.put_channel(dto, false, muted);
            }
        }
        if let Some(subs) = &reg.subscriptions {
            for s in subs {
                self.put_channel(s, true, s.is_muted);
            }
            let channels = &self.channels;
            self.topics
                .retain(|id, _| channels.get(id).is_some_and(|c| c.subscribed));
        }
    }

    /// Whether the user is subscribed to `id`, archived or not.
    pub(crate) fn is_subscribed(&self, id: ChannelId) -> bool {
        self.channels.get(&id).is_some_and(|c| c.subscribed)
            || self.archived_channels.get(&id) == Some(&true)
    }

    /// Adds or replaces a Channel. One the user is not subscribed to is never pinned.
    pub(crate) fn put_channel(&mut self, dto: &SubscriptionDto, subscribed: bool, muted: bool) {
        let id = ChannelId(dto.stream_id);
        if dto.is_archived {
            self.archived_channels.insert(id, subscribed);
        } else {
            self.archived_channels.remove(&id);
        }
        self.unread.set_channel_archived(id, dto.is_archived);
        self.channels.insert(
            id,
            ChannelSummary {
                id,
                name: dto.name.clone(),
                subscribed: subscribed && !dto.is_archived,
                muted,
                pinned: subscribed && dto.pin_to_top,
                color: dto.color.clone(),
                description: dto.description.clone(),
                invite_only: dto.invite_only,
            },
        );
    }

    /// Hides an archived Channel with its Topics and unread counts, or brings an unarchived one
    /// back. Returns whether that changed the known Channel `id`. Zulip's `do_deactivate_stream`
    /// marks no message read, so the unread IDs are kept until it is unarchived.
    pub(crate) fn set_channel_archived(&mut self, id: ChannelId, archived: bool) -> bool {
        let Some(channel) = self.channels.get_mut(&id) else {
            return false;
        };
        if archived == self.archived_channels.contains_key(&id) {
            return false;
        }
        if archived {
            self.archived_channels.insert(id, channel.subscribed);
            channel.subscribed = false;
            self.topics.remove(&id);
        } else if self.archived_channels.remove(&id) == Some(true) {
            channel.subscribed = true;
            self.unread.set_channel_muted(id, channel.muted);
        }
        self.unread.set_channel_archived(id, archived);
        true
    }

    /// Replaces the custom emoji, sorting them by `(name, id)`.
    pub fn set_custom_emoji(&mut self, mut emoji: Vec<CustomEmoji>) {
        emoji.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
        self.custom_emoji = emoji;
    }

    /// The custom emoji that can still be used, sorted by `(name, id)`.
    pub fn active_custom_emoji(&self) -> impl Iterator<Item = &CustomEmoji> {
        self.custom_emoji.iter().filter(|e| !e.deactivated)
    }

    /// The absolute image URL of a `realm_emoji` reaction, whether or not the emoji is still
    /// active. `emoji_code` is the emoji's ID; the name is tried when no ID matches. `None` for
    /// other reaction types, unknown emoji, and URLs [`zapi::resolve_realm_url`] refuses.
    pub fn resolve_custom_emoji_url(
        &self,
        reaction_type: &str,
        emoji_code: &str,
        emoji_name: &str,
    ) -> Option<String> {
        if reaction_type != "realm_emoji" {
            return None;
        }
        // An active emoji may reuse the name of a deactivated one, so it is tried first.
        let emoji = self
            .custom_emoji
            .iter()
            .find(|e| e.id == emoji_code)
            .or_else(|| self.active_custom_emoji().find(|e| e.name == emoji_name))
            .or_else(|| self.custom_emoji.iter().find(|e| e.name == emoji_name))?;
        zapi::resolve_realm_url(&self.realm_url, &emoji.source_url)
    }

    /// Active custom emoji paired with their resolved image URLs, parsing `realm_url` once.
    pub fn active_custom_emoji_with_urls(
        &self,
    ) -> impl Iterator<Item = (&CustomEmoji, Option<String>)> {
        let base = zapi::parse_realm_url(&self.realm_url);
        self.active_custom_emoji().map(move |e| {
            let url = base
                .as_ref()
                .and_then(|b| zapi::resolve_realm_url_with_base(b, &e.source_url));
            (e, url)
        })
    }

    /// The absolute image URLs of every custom emoji, including deactivated ones.
    pub fn allowed_custom_emoji_urls(&self) -> BTreeSet<String> {
        let Some(base) = zapi::parse_realm_url(&self.realm_url) else {
            return BTreeSet::new();
        };
        self.custom_emoji
            .iter()
            .filter_map(|e| zapi::resolve_realm_url_with_base(&base, &e.source_url))
            .collect()
    }

    /// Adds the Channel, participants, and sender named by a message when they are not known
    /// yet, for example a private Channel the user left. Known entries are never changed.
    /// Returns whether anything was added.
    pub fn learn_names_from_message(&mut self, dto: &MessageDto) -> bool {
        self.learn_names_into(dto, &mut Vec::new())
    }

    /// Like [`Self::learn_names_from_message`], also pushing `UpsertChannel` / `UpsertUser` into
    /// `changes` for every newly learned entry.
    pub(crate) fn learn_names_into(
        &mut self,
        dto: &MessageDto,
        changes: &mut Vec<crate::SidebarChange>,
    ) -> bool {
        let before = changes.len();
        match &dto.display_recipient {
            DisplayRecipient::Channel(name) => {
                if let Some(id) = dto.stream_id.map(ChannelId)
                    && dto.is_channel_message()
                    && !name.is_empty()
                    && !self.channels.contains_key(&id)
                {
                    let channel = ChannelSummary {
                        id,
                        name: name.clone(),
                        subscribed: false,
                        muted: false,
                        pinned: false,
                        color: None,
                        description: String::new(),
                        invite_only: false,
                    };
                    self.channels.insert(id, channel.clone());
                    changes.push(crate::SidebarChange::UpsertChannel(channel));
                }
            }
            DisplayRecipient::Users(users) => {
                for u in users {
                    self.learn_user_into(UserId(u.id), &u.full_name, changes);
                }
            }
        }
        self.learn_user_into(UserId(dto.sender_id), &dto.sender_full_name, changes);
        changes.len() > before
    }

    fn learn_user_into(
        &mut self,
        id: UserId,
        full_name: &str,
        changes: &mut Vec<crate::SidebarChange>,
    ) {
        if !full_name.is_empty() && !self.users.contains_key(&id) {
            let user = UserSummary {
                id,
                full_name: full_name.to_owned(),
                is_bot: false,
                is_active: false,
                avatar_url: None,
            };
            self.users.insert(id, user.clone());
            changes.push(crate::SidebarChange::UpsertUser(user));
        }
    }

    /// Rebuilds the Direct Message list from `recent_private_conversations`, then adds any
    /// Conversation with unread messages that the list lacks. Previews of Conversations that stay
    /// are kept, unless their message is newer than the server's newest: that one was deleted.
    fn load_dm_conversations(&mut self, reg: &RegisterResponse) {
        let me = self.user_id;
        let mut previews = BTreeMap::new();
        if let Some(recent) = &reg.recent_private_conversations {
            for dm in self.dm_conversations.drain(..) {
                if let Some(preview) = dm.preview {
                    previews.insert(dm.key, preview);
                }
            }
            for dm in recent {
                let users = dm.user_ids.iter().copied().map(UserId).chain(me);
                self.note_dm_unsorted(
                    ConversationKey::direct_message(users),
                    MessageId(dm.max_message_id),
                );
            }
            for dm in &mut self.dm_conversations {
                dm.preview = previews
                    .remove(&dm.key)
                    .filter(|p| p.message_id <= dm.max_message_id);
            }
        }
        let Some(snapshot) = &reg.unread_msgs else {
            self.sort_dm_conversations();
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
            let Some(parsed) = crate::unread::parse_huddle_user_ids(&group.user_ids_string) else {
                continue;
            };
            if let Some(id) = max_id(&group.unread_message_ids) {
                unread.push((
                    ConversationKey::direct_message(parsed.into_iter().chain(me)),
                    id,
                ));
            }
        }
        for (key, id) in unread {
            if !self.dm_conversations.iter().any(|d| d.key == key) {
                // Tradeoff: drops newer read previews if `/register` omitted the DM from `recent_private_conversations`.
                let preview = previews.remove(&key).filter(|p| p.message_id <= id);
                self.note_dm_unsorted(key.clone(), id);
                if let Some(preview) = preview {
                    self.apply_dm_preview_unsorted(&key, preview);
                }
            }
        }
        self.sort_dm_conversations();
    }

    /// Shows `preview` for the Direct Message Conversation `key`, adding the Conversation when the
    /// list lacks it, unless a newer message is shown already. Ignored for a Channel Topic.
    pub fn apply_dm_preview(&mut self, key: &ConversationKey, preview: DmPreview) {
        self.apply_dm_preview_unsorted(key, preview);
        self.sort_dm_conversations();
    }

    fn apply_dm_preview_unsorted(&mut self, key: &ConversationKey, preview: DmPreview) {
        self.note_dm_unsorted(key.clone(), preview.message_id);
        if let Some(dm) = self.dm_conversations.iter_mut().find(|d| &d.key == key)
            && dm
                .preview
                .as_ref()
                .is_none_or(|shown| preview.message_id >= shown.message_id)
        {
            dm.preview = Some(preview);
        }
    }

    /// Applies previews read from the local cache, as [`AccountState::apply_dm_preview`] does.
    pub fn apply_cached_dm_previews(&mut self, previews: Vec<(ConversationKey, DmPreview)>) {
        for (key, preview) in previews {
            self.apply_dm_preview_unsorted(&key, preview);
        }
        self.sort_dm_conversations();
    }

    /// Marks every Direct Message without a preview as one whose newest cached message is still to
    /// be read, so that a start need not read them all.
    pub fn defer_dm_previews(&mut self) {
        let without = self.dm_conversations.iter().filter(|d| d.preview.is_none());
        self.deferred_dm_previews = without.map(|d| d.key.clone()).collect();
    }

    /// Those of `wanted` whose preview is still to be read, with the newest message each is known
    /// to have. The cache can hold a newer one that was deleted since. Each is returned only once,
    /// unless [`AccountState::put_back_deferred_dm_previews`] returns it.
    pub fn take_deferred_dm_previews(
        &mut self,
        wanted: &[&ConversationKey],
    ) -> Vec<(ConversationKey, MessageId)> {
        let deferred = &mut self.deferred_dm_previews;
        let taken: BTreeSet<&ConversationKey> = wanted
            .iter()
            .copied()
            .filter(|key| deferred.remove(*key))
            .collect();
        if taken.is_empty() {
            return Vec::new();
        }
        self.dm_conversations
            .iter()
            .filter(|d| d.preview.is_none() && taken.contains(&d.key))
            .map(|d| (d.key.clone(), d.max_message_id))
            .collect()
    }

    pub fn put_back_deferred_dm_previews(&mut self, unread: Vec<(ConversationKey, MessageId)>) {
        self.deferred_dm_previews
            .extend(unread.into_iter().map(|(key, _)| key));
    }

    /// Shows the previews read for [`AccountState::take_deferred_dm_previews`]. A preview that is
    /// there already stays, and so does the order of the list.
    pub fn fill_dm_previews(&mut self, previews: Vec<(ConversationKey, DmPreview)>) {
        let mut previews: BTreeMap<_, _> = previews.into_iter().collect();
        for dm in &mut self.dm_conversations {
            if dm.preview.is_none() {
                dm.preview = previews.remove(&dm.key);
            }
        }
    }

    /// Records that the Direct Message Conversation `key` saw message `max_message_id`,
    /// keeping the list sorted most recent first.
    pub fn note_dm(&mut self, key: ConversationKey, max_message_id: MessageId) {
        self.note_dm_unsorted(key, max_message_id);
        self.sort_dm_conversations();
    }

    fn note_dm_unsorted(&mut self, key: ConversationKey, max_message_id: MessageId) {
        if !matches!(&key, ConversationKey::DirectMessage(users) if !users.is_empty()) {
            return;
        }
        match self.dm_conversations.iter_mut().find(|d| d.key == key) {
            Some(summary) => summary.max_message_id = summary.max_message_id.max(max_message_id),
            None => self.dm_conversations.push(DmSummary {
                key,
                max_message_id,
                preview: None,
            }),
        }
    }

    fn sort_dm_conversations(&mut self) {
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
    /// the window are newer (live events or a server fetch) and are kept as they are. A page
    /// older than the whole window can detach it from the live edge, as in
    /// [`MessageWindow::insert_older`].
    ///
    /// `found_oldest` says that `messages` starts at the first message of the Conversation. The
    /// window then does too, unless it starts elsewhere or had no room for that message. Without
    /// any messages it says nothing.
    pub fn apply_cached_messages(
        &mut self,
        conversation: &ConversationKey,
        messages: Vec<MessageView>,
        found_oldest: bool,
    ) {
        let same_conv = self.messages.conversation.as_ref() == Some(conversation);
        let orig_min_id = messages
            .iter()
            .filter(|m| &m.conversation == conversation)
            .map(|m| m.id)
            .min();
        let messages: Vec<MessageView> = messages
            .into_iter()
            .filter(|m| {
                &m.conversation == conversation
                    && !(same_conv && self.messages.is_deleted_since_resync(m.id))
            })
            .collect();
        let Some(max_id) = messages.iter().map(|m| m.id).max() else {
            return;
        };
        if same_conv {
            let new: Vec<MessageView> = messages
                .into_iter()
                .filter(|m| !self.messages.contains(m.id))
                .collect();
            // An empty detached window is waiting for the page a link asked for, and the cache
            // can stand in for it.
            let older = match self.messages.id_range() {
                Some((min, _)) => new.iter().all(|m| m.id < min),
                None => self.detached_from_live,
            };
            if older {
                self.detached_from_live |= self.messages.insert_older(new);
            } else if !self.detached_from_live {
                for view in new {
                    self.messages.upsert(view);
                }
            }
            let front = self.messages.id_range().map(|(oldest, _)| oldest);
            if found_oldest && orig_min_id.is_some() && front == orig_min_id {
                self.messages.set_found_oldest(true);
            }
        }
        self.note_conversation(conversation, max_id);
    }

    /// The listed Topic of `channel` with this name, or else the newest that differs from it in
    /// case only: a server takes both for the same Topic.
    pub(crate) fn listed_topic(&self, channel: ChannelId, topic: &str) -> Option<&TopicSummary> {
        let topics = self.topics.get(&channel)?;
        let lower = topic.to_lowercase();
        topics
            .iter()
            .find(|t| t.name == topic)
            .or_else(|| topics.iter().find(|t| t.name.to_lowercase() == lower))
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
    /// Unix time as the same input reported it.
    pub unix_secs: i64,
}

impl AppState {
    pub(crate) fn now(&self) -> Now {
        Now {
            ms: self.now_ms,
            unix_secs: self.unix_secs,
        }
    }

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
