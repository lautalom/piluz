//! Keeps one Zulip event queue alive per Account.
//!
//! An [`AccountSupervisor`] registers a queue, long-polls `GET /events`, reconnects with
//! jittered exponential backoff, and re-registers after `BAD_EVENT_QUEUE_ID`, reporting
//! everything as [`SyncSignal`]s. Events from one queue are emitted in ascending id order and
//! at most once, even when the server reorders or repeats them. It also runs the fetches and
//! writes requested with [`SyncCommand`]s. It holds no UI or SQL handles.
//!
//! While connected it reports the user's presence and asks for everyone else's at the interval the
//! server names. Zulip stops sending `presence` events in large Organizations, so the answers are
//! the only source there. A failed report is only logged.
//!
//! The server is not trusted to pace the loop. The long-poll timeout it asks for is clamped,
//! queues that keep expiring and polls that keep returning at once without news are retried
//! after the same delays as errors, and only a fixed number of fetches and writes run at a
//! time.
//!
//! A supervisor stops for good only when retrying does not help: Zulip itself refused the
//! credentials, a proxy keeps answering 401, the server is too old, or the realm URL is
//! unusable. It then reports a failure for every command it has not finished, so no caller waits
//! for a result that never comes.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::future::Future;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::mpsc;
use tokio::task::{self, JoinError, JoinHandle, JoinSet};
use tokio::time::Instant;
use zapi::{
    Anchor, ApiError, ChannelTopicDto, FlagOp, FlagsForNarrowRequest, GetMessagesQuery,
    GetMessagesResponse, IDEMPOTENCY_KEY_FEATURE_LEVEL, IDEMPOTENCY_KEY_IN_USE,
    PresenceStatusParam, RawEvent, ReactionRequest, RegisterRequest, RegisterResponse,
    SendMessageRequest, TypingRequest, UpdateMessageRequest, UpdatePresenceRequest,
    UpdatePresenceResponse, ZulipClient, ZulipEvent, ZulipEventEnvelope,
};
use zmodel::{
    AccountId, ActiveView, AllOrgSearch, ChannelId, ConversationKey, DraftKey, MessageId,
    SendFailure, SentLookup, VisibilityPolicy,
};

pub use zmodel::ConnectionState;

/// How long shutdown waits for `DELETE /events` before giving up on it.
const DELETE_QUEUE_TIMEOUT: Duration = Duration::from_secs(5);

/// Most `POST /messages/flags/narrow` requests one [`SyncCommand::MarkFlagsForNarrow`]
/// sends before it stops paging.
const MAX_FLAG_NARROW_PAGES: usize = 20;

/// Bounds for the server's `event_queue_longpoll_timeout_seconds`. Zulip sends 90.
const MIN_LONGPOLL_TIMEOUT_SECS: u64 = 10;
const MAX_LONGPOLL_TIMEOUT_SECS: u64 = 300;

/// Most history and feed pages, media downloads, Topic lists, and writes running at once. Later
/// commands of the same kind wait their turn in the order they were sent. The kinds do not wait
/// for each other, so opening a Conversation is not held up by the Topic lists of every Channel
/// or by slow downloads. Channel changes run one at a time, because Zulip keeps the value of
/// whichever request it handles last, and two requests at once can arrive in either order.
const MAX_INFLIGHT_PAGES: usize = 32;
const MAX_INFLIGHT_MEDIA: usize = 32;
const MAX_INFLIGHT_TOPICS: usize = 4;
const MAX_INFLIGHT_WRITES: usize = 32;
const MAX_INFLIGHT_CHANNEL_WRITES: usize = 1;
const MAX_INFLIGHT_STAR_WRITES: usize = 1;

/// Most commands waiting behind each limit. A command that does not fit fails at once with
/// [`QUEUE_FULL`] instead of growing memory. Topic lists get more room because registering asks
/// for one per Channel.
const MAX_WAITING: usize = 1024;
const MAX_WAITING_TOPICS: usize = 4096;

/// The error text of a command refused because too many are already waiting.
const QUEUE_FULL: &str = "too many pending requests";

/// The error text of a command the supervisor did not finish because it stopped.
const CUT_OFF: &str = "stopped before finishing";

/// Longest pause of fetches after a 429, whatever `Retry-After` says.
const MAX_FETCH_PAUSE: Duration = Duration::from_secs(600);

/// How long each request that reads a replaced queue one last time may take. The replacement is
/// already registered, so its events wait for this.
const LAST_READ_TIMEOUT: Duration = Duration::from_secs(10);

/// How many HTTP 401 answers in a row that did not come from Zulip stop the supervisor.
/// `dont_block` polls that succeed in between do not break the row.
const MAX_UNCONFIRMED_401S: u32 = 3;

/// Bounds for the server's `server_presence_ping_interval_seconds`, and the interval when it sends
/// none. Zulip sends 60.
const MIN_PRESENCE_INTERVAL_SECS: u64 = 15;
const MAX_PRESENCE_INTERVAL_SECS: u64 = 600;
const DEFAULT_PRESENCE_INTERVAL_SECS: u64 = 60;

/// How long after their last activity the user is still reported as active.
const ACTIVE_AFTER_INPUT: Duration = Duration::from_secs(180);

/// The `last_update_id` that asks for every user's presence.
const ALL_PRESENCES: i64 = -1;

/// Reconnect, long-poll, and presence timing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncConfig {
    pub min_backoff: Duration,
    pub max_backoff: Duration,
    /// Added to the server's `event_queue_longpoll_timeout_seconds`, kept within 10 to 300 s,
    /// for the HTTP timeout.
    pub longpoll_padding: Duration,
    /// Upper bound of the random delay between a `restart` event with a new feature level and the
    /// re-registration that picks up the server's new capabilities. Zulip asks clients to spread
    /// it over five minutes or more, so they do not all register at once.
    pub restart_reregister_delay: Duration,
    /// Time between presence reports. `None` uses the server's
    /// `server_presence_ping_interval_seconds`, kept within 15 to 600 s, or 60 s without one.
    pub presence_poll_interval: Option<Duration>,
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self {
            min_backoff: Duration::from_secs(1),
            max_backoff: Duration::from_secs(60),
            longpoll_padding: Duration::from_secs(10),
            restart_reregister_delay: Duration::from_secs(300),
            presence_poll_interval: None,
        }
    }
}

/// Requests sent to a running supervisor.
///
/// Fetches and writes run as separate tasks next to the event long-poll, so a slow request
/// never delays events and a command never restarts the long-poll. Fetches are
/// `FetchHistory`, `FetchFeed`, `FetchRecentDms`, `FetchAllOrgSearch`, `FetchChannelTopics`,
/// `FetchMedia`, and `FetchPublicMedia`; every other command except `ReportActivity` and
/// `Shutdown` is a write. A queue expiry aborts fetches but lets writes finish and report.
///
/// At most 32 message pages (history, feeds, recent Direct Messages, and all-Organizations
/// searches), 32 media downloads, 4 Topic lists, and 32 writes run at once. `SubscribeChannel`,
/// `UnsubscribeChannel`, `SetChannelMuted`, and `UpdateUserTopic` run one at a time in the order
/// they were sent, so the server ends at the last one. Each kind has its own queue of up to 1024 more (4096 for
/// Topic lists), and commands past that report an error right away. When a fetch gets HTTP 429, no
/// new fetch starts until the server's `Retry-After` has passed; the ones already sent report their
/// own result. A 429 for `FetchPublicMedia` pauses nothing, because it can come from another
/// server.
///
/// `Debug` never prints message bodies, filenames, file bytes, media URLs (they can carry signed
/// tokens), search queries, emails in narrows, or submessage content. `FetchFeed`,
/// `FetchRecentDms`, `FetchAllOrgSearch`, `MarkFlagsForNarrow`, and `UpdateUserTopic` also leave
/// out narrow operands and Topic names, printing lengths instead, as `SubscribeChannel` and `UnsubscribeChannel` do for the
/// Channel name. Other commands print their `ConversationKey` or
/// `DraftKey`, which name the Topic, and `FetchHistory` prints its query. `SendReply` prints only
/// the length of the message.
#[derive(Clone, PartialEq)]
pub enum SyncCommand {
    /// `GET /messages` for a Conversation. Reports [`SyncSignal::HistoryLoaded`] or
    /// [`SyncSignal::HistoryFailed`].
    FetchHistory {
        conversation: ConversationKey,
        query: GetMessagesQuery,
    },
    /// `GET /messages` for a feed view such as the Combined Feed, Starred, Mentions, or a
    /// search. Reports [`SyncSignal::FeedLoaded`] or [`SyncSignal::FeedFailed`] with the same
    /// `view` and `generation`, so the caller can tell an answer to an earlier request for the
    /// view from the answer to the latest one.
    FetchFeed {
        view: ActiveView,
        generation: u64,
        query: GetMessagesQuery,
    },
    /// `GET /messages` for the newest Direct Messages of every Conversation. Reports
    /// [`SyncSignal::RecentDmsLoaded`] or [`SyncSignal::RecentDmsFailed`].
    FetchRecentDms { query: GetMessagesQuery },
    /// `GET /messages` for a search of all Organizations, which can be in the view of another
    /// Account. Reports [`SyncSignal::AllOrgSearchFetched`] or
    /// [`SyncSignal::AllOrgSearchFetchFailed`] with the same `search`.
    FetchAllOrgSearch {
        search: AllOrgSearch,
        request: GetMessagesQuery,
    },
    /// `GET /users/me/{channel_id}/topics`. Reports [`SyncSignal::TopicsLoaded`] or
    /// [`SyncSignal::TopicsFailed`]. Set `allow_empty_topic_name` only for servers at FL 334 or
    /// later.
    FetchChannelTopics {
        channel_id: ChannelId,
        allow_empty_topic_name: bool,
    },
    /// Downloads `/user_uploads/...` or `/user_avatars/...` with the Account's credentials.
    FetchMedia { url: String },
    /// Downloads an absolute media URL, such as a custom emoji on a CDN, without the Account's
    /// credentials. Reports [`SyncSignal::MediaFetched`].
    FetchPublicMedia { url: String },
    /// `POST /messages`. Reports [`SyncSignal::SendFinished`] with the request's `local_id`. The
    /// supervisor fills in the `queue_id`, so that the message's event names the `local_id`, and
    /// drops the `idempotency_key` for a server that does not honour it.
    Send { request: SendMessageRequest },
    /// Looks for a message that may have been sent. Reports [`SyncSignal::SentLookedUp`].
    FindSent { lookup: SentLookup },
    /// `POST /messages` for text that is in no Draft, such as a reply typed into a notification.
    /// Reports [`SyncSignal::ReplyFinished`] with the same `conversation`. A separate command,
    /// because a [`SyncCommand::Send`] belongs to an outbox entry and a reply has none.
    SendReply {
        conversation: ConversationKey,
        request: SendMessageRequest,
    },
    /// `GET /messages/{id}` for the Markdown source. Reports
    /// [`SyncSignal::RawMessageLoaded`].
    FetchRawMessage { message_id: MessageId },
    /// `PATCH /messages/{id}`. Reports [`SyncSignal::EditMessageFinished`].
    EditMessage {
        message_id: MessageId,
        request: UpdateMessageRequest,
    },
    /// `DELETE /messages/{id}`. Reports [`SyncSignal::DeleteMessageFinished`].
    DeleteMessage { message_id: MessageId },
    /// Adds the reaction when `add` is true and removes it otherwise. Reports
    /// [`SyncSignal::ReactionFinished`].
    ToggleReaction {
        message_id: MessageId,
        add: bool,
        request: ReactionRequest,
    },
    /// `POST /user_uploads`. Reports [`SyncSignal::FileUploaded`] with the same `key` and
    /// `filename`.
    UploadFile {
        key: DraftKey,
        filename: String,
        bytes: Vec<u8>,
    },
    /// `POST /users/me/avatar`: makes `bytes` the user's profile picture. Reports
    /// [`SyncSignal::AvatarUpdated`].
    UploadAvatar { filename: String, bytes: Vec<u8> },
    /// `DELETE /users/me/avatar`: removes the picture the user uploaded. Reports
    /// [`SyncSignal::AvatarUpdated`].
    ResetAvatar,
    /// `POST /typing`. Reports nothing; a failure is only logged.
    SetTyping { request: TypingRequest },
    /// `POST /messages/flags`. Reports [`SyncSignal::FlagsUpdated`].
    MarkFlags {
        message_ids: Vec<MessageId>,
        op: FlagOp,
        flag: String,
    },
    /// `POST /messages/flags/narrow`, repeated for up to 20 pages while the server reports
    /// more matching messages after the last one it processed. Pages after the first start
    /// just after that message. Reports one [`SyncSignal::FlagsUpdated`].
    MarkFlagsForNarrow { request: FlagsForNarrowRequest },
    /// `POST /user_topics`. Reports [`SyncSignal::UserTopicUpdated`] with the same
    /// `previous_policy`, which is what the caller goes back to when the server refuses.
    UpdateUserTopic {
        channel_id: ChannelId,
        topic: String,
        policy: VisibilityPolicy,
        previous_policy: VisibilityPolicy,
    },
    /// `POST /users/me/subscriptions` for the Channel called `name`. Reports
    /// [`SyncSignal::ChannelSubscriptionFinished`] with `subscribed: true`.
    SubscribeChannel { channel_id: ChannelId, name: String },
    /// `DELETE /users/me/subscriptions` for the Channel called `name`. Reports
    /// [`SyncSignal::ChannelSubscriptionFinished`] with `subscribed: false`.
    UnsubscribeChannel { channel_id: ChannelId, name: String },
    /// `POST /users/me/subscriptions/properties`. Reports [`SyncSignal::ChannelMuteUpdated`] with
    /// the same `previous_muted`, which is what the caller goes back to when the server refuses.
    SetChannelMuted {
        channel_id: ChannelId,
        muted: bool,
        previous_muted: bool,
    },
    /// `POST /submessage` for a poll or todo widget; `content` is a JSON string. Reports
    /// [`SyncSignal::SubmessagePosted`].
    PostSubmessage {
        message_id: MessageId,
        msg_type: String,
        content: String,
    },
    CreateReminder {
        message_id: MessageId,
        deliver_at: i64,
    },
    /// The user interacted with the app just now, so the next presence reports say `active`. Sends
    /// no request of its own and reports nothing.
    ReportActivity,
    /// Deletes the queue and stops the supervisor. In-flight fetches and writes are
    /// aborted.
    Shutdown,
}

macro_rules! zsync_dbg_fields {
    ($s:expr;) => {};
    ($s:expr; $field:ident => $label:literal : $val:expr $(, $($rest:tt)*)?) => {
        $s.field($label, &$val);
        zsync_dbg_fields!($s; $($($rest)*)?);
    };
    ($s:expr; $field:ident => $val:expr $(, $($rest:tt)*)?) => {
        $s.field(stringify!($field), &$val);
        zsync_dbg_fields!($s; $($($rest)*)?);
    };
    ($s:expr; $field:ident $(, $($rest:tt)*)?) => {
        $s.field(stringify!($field), $field);
        zsync_dbg_fields!($s; $($($rest)*)?);
    };
}

macro_rules! zsync_dbg_struct {
    ($f:expr, $name:ident, non_exhaustive, $($fields:tt)*) => {{
        let mut s = $f.debug_struct(stringify!($name));
        zsync_dbg_fields!(s; $($fields)*);
        s.finish_non_exhaustive()
    }};
    ($f:expr, $name:ident, exhaustive, $($fields:tt)*) => {{
        let mut s = $f.debug_struct(stringify!($name));
        zsync_dbg_fields!(s; $($fields)*);
        s.finish()
    }};
}

fn redacted_len_result(result: &Result<String, String>) -> Result<usize, &str> {
    match result {
        Ok(s) => Ok(s.len()),
        Err(err) => Err(err.as_str()),
    }
}

impl fmt::Debug for SyncCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FetchHistory {
                conversation,
                query,
            } => zsync_dbg_struct!(f, FetchHistory, exhaustive, conversation, query),
            Self::FetchFeed {
                view,
                generation,
                query,
            } => {
                zsync_dbg_struct!(f, FetchFeed, non_exhaustive, view, generation, query => "anchor": &query.anchor, query => "num_before": &query.num_before, query => "num_after": &query.num_after, query => "narrow_len": query.narrow.len())
            }
            Self::FetchAllOrgSearch { search, request } => {
                zsync_dbg_struct!(f, FetchAllOrgSearch, non_exhaustive, search, request => "anchor": &request.anchor, request => "num_before": &request.num_before, request => "num_after": &request.num_after, request => "narrow_len": request.narrow.len())
            }
            Self::FetchRecentDms { query } => {
                zsync_dbg_struct!(f, FetchRecentDms, non_exhaustive, query => "anchor": &query.anchor, query => "num_before": &query.num_before, query => "num_after": &query.num_after, query => "narrow_len": query.narrow.len())
            }
            Self::FetchChannelTopics {
                channel_id,
                allow_empty_topic_name,
            } => zsync_dbg_struct!(
                f,
                FetchChannelTopics,
                exhaustive,
                channel_id,
                allow_empty_topic_name
            ),
            Self::FetchMedia { url } => {
                zsync_dbg_struct!(f, FetchMedia, non_exhaustive, url => "url_len": url.len())
            }
            Self::FetchPublicMedia { .. } => {
                f.debug_struct("FetchPublicMedia").finish_non_exhaustive()
            }
            Self::Send { request } => zsync_dbg_struct!(f, Send, exhaustive, request),
            Self::FindSent { lookup } => zsync_dbg_struct!(f, FindSent, exhaustive, lookup),
            Self::SendReply { request, .. } => {
                zsync_dbg_struct!(f, SendReply, non_exhaustive, request => "content_len": request.content.len())
            }
            Self::FetchRawMessage { message_id } => {
                zsync_dbg_struct!(f, FetchRawMessage, exhaustive, message_id)
            }
            Self::EditMessage {
                message_id,
                request,
            } => zsync_dbg_struct!(f, EditMessage, exhaustive, message_id, request),
            Self::DeleteMessage { message_id } => {
                zsync_dbg_struct!(f, DeleteMessage, exhaustive, message_id)
            }
            Self::ToggleReaction {
                message_id,
                add,
                request,
            } => {
                zsync_dbg_struct!(f, ToggleReaction, non_exhaustive, message_id, add, request => "emoji_name": &request.emoji_name)
            }
            Self::UploadFile {
                key,
                filename,
                bytes,
            } => {
                zsync_dbg_struct!(f, UploadFile, exhaustive, key, filename => "filename_len": filename.len(), bytes => "bytes_len": bytes.len())
            }
            Self::UploadAvatar { filename, bytes } => {
                zsync_dbg_struct!(f, UploadAvatar, exhaustive, filename => "filename_len": filename.len(), bytes => "bytes_len": bytes.len())
            }
            Self::ResetAvatar => f.write_str("ResetAvatar"),
            Self::SetTyping { request } => {
                zsync_dbg_struct!(f, SetTyping, non_exhaustive, request => "op": &request.op)
            }
            Self::MarkFlags {
                message_ids,
                op,
                flag,
            } => {
                zsync_dbg_struct!(f, MarkFlags, exhaustive, message_ids => "messages": message_ids.len(), op, flag)
            }
            Self::MarkFlagsForNarrow { request } => {
                zsync_dbg_struct!(f, MarkFlagsForNarrow, non_exhaustive, request => "anchor": &request.anchor, request => "num_before": &request.num_before, request => "num_after": &request.num_after, request => "narrow_len": request.narrow.len(), request => "op": &request.op, request => "flag": &request.flag)
            }
            Self::UpdateUserTopic {
                channel_id,
                topic,
                policy,
                previous_policy,
            } => {
                zsync_dbg_struct!(f, UpdateUserTopic, exhaustive, channel_id, topic => "topic_len": topic.len(), policy, previous_policy)
            }
            Self::SubscribeChannel { channel_id, name } => {
                zsync_dbg_struct!(f, SubscribeChannel, exhaustive, channel_id, name => "name_len": name.len())
            }
            Self::UnsubscribeChannel { channel_id, name } => {
                zsync_dbg_struct!(f, UnsubscribeChannel, exhaustive, channel_id, name => "name_len": name.len())
            }
            Self::SetChannelMuted {
                channel_id,
                muted,
                previous_muted,
            } => zsync_dbg_struct!(
                f,
                SetChannelMuted,
                exhaustive,
                channel_id,
                muted,
                previous_muted
            ),
            Self::PostSubmessage {
                message_id,
                msg_type,
                content,
            } => {
                zsync_dbg_struct!(f, PostSubmessage, exhaustive, message_id, msg_type, content => "content_len": content.len())
            }
            Self::CreateReminder {
                message_id,
                deliver_at,
            } => zsync_dbg_struct!(f, CreateReminder, exhaustive, message_id, deliver_at),
            Self::ReportActivity => f.write_str("ReportActivity"),
            Self::Shutdown => f.write_str("Shutdown"),
        }
    }
}

/// Whether fetching the same media again can succeed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaFetchErrorKind {
    /// The server refused this URL or has nothing there, or the body is too large.
    Permanent,
    /// The network, a proxy, a rate limit, a server error, or a full queue got in the way.
    Transient,
}

impl MediaFetchErrorKind {
    fn of(err: &ApiError) -> Self {
        match err {
            ApiError::Connect(_)
            | ApiError::Transport(_)
            | ApiError::RateLimited { .. }
            | ApiError::ProxyUnauthorized
            | ApiError::Http {
                status: 408 | 500..,
                ..
            } => Self::Transient,
            // 301 and 308 say the file has moved for good; the others are how a proxy shows a
            // maintenance or sign-in page.
            ApiError::Redirect { status } if !matches!(status, 301 | 308) => Self::Transient,
            _ => Self::Permanent,
        }
    }
}

/// Why a media download failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct MediaFetchError {
    pub kind: MediaFetchErrorKind,
    /// Text from [`safe_write_error`], so it never holds the URL or the response body.
    pub message: String,
}

impl MediaFetchError {
    fn transient(message: &str) -> Self {
        Self {
            kind: MediaFetchErrorKind::Transient,
            message: message.to_owned(),
        }
    }
}

impl From<&ApiError> for MediaFetchError {
    fn from(err: &ApiError) -> Self {
        Self {
            kind: MediaFetchErrorKind::of(err),
            message: safe_write_error(err),
        }
    }
}

/// Prints a Conversation's IDs and the length of its Topic name.
struct ConversationIds<'a>(&'a ConversationKey);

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

/// Reports from a supervisor, tagged with the Account on the shared channel.
///
/// `Debug` prints sizes and IDs only: no media or upload URLs, no bytes, no filenames, no message
/// content, no search queries, and no keys of a presence answer. `HistoryLoaded`, the failed-fetch
/// signals, and `UserTopicUpdated` also leave out the Topic name. Every error text comes from
/// [`safe_write_error`] or is fixed.
#[derive(Clone, PartialEq)]
// `Event` (about 360 bytes) is the largest variant and also the most frequent one, so
// boxing it would cost an allocation per event to shrink the rare signals.
#[allow(clippy::large_enum_variant)]
pub enum SyncSignal {
    /// A queue is registered and its snapshot is in `response`.
    ///
    /// `planned_replacement` is true when this queue took over from one that still worked, after
    /// a server upgrade, and every event of the old queue was delivered first. What the caller
    /// has loaded is then still complete. It is false for the first queue, after an expiry, and
    /// when the old queue could not be read to its end, because messages can be missing.
    Registered {
        /// Boxed: a `RegisterResponse` is far larger than any other variant and arrives once
        /// per queue.
        response: Box<RegisterResponse>,
        planned_replacement: bool,
    },
    Event(ZulipEventEnvelope),
    /// The result of [`SyncCommand::FetchHistory`] for `conversation`. `before_id` is the
    /// message the query was anchored at: `Some` for an older page, `None` for the newest one.
    HistoryLoaded {
        conversation: ConversationKey,
        before_id: Option<MessageId>,
        response: GetMessagesResponse,
    },
    /// A [`SyncCommand::FetchHistory`] for `conversation` failed. `before_id` is as in
    /// `HistoryLoaded`.
    HistoryFailed {
        conversation: ConversationKey,
        before_id: Option<MessageId>,
        error: String,
    },
    /// The result of [`SyncCommand::FetchFeed`] for `view`.
    FeedLoaded {
        view: ActiveView,
        generation: u64,
        response: GetMessagesResponse,
    },
    /// A [`SyncCommand::FetchFeed`] for `view` failed.
    FeedFailed {
        view: ActiveView,
        generation: u64,
        error: String,
    },
    /// The result of [`SyncCommand::FetchRecentDms`].
    RecentDmsLoaded {
        response: GetMessagesResponse,
    },
    /// A [`SyncCommand::FetchRecentDms`] failed.
    RecentDmsFailed {
        error: String,
    },
    /// The result of [`SyncCommand::FetchAllOrgSearch`] for `search`.
    AllOrgSearchFetched {
        search: AllOrgSearch,
        response: GetMessagesResponse,
    },
    /// A [`SyncCommand::FetchAllOrgSearch`] for `search` failed.
    AllOrgSearchFetchFailed {
        search: AllOrgSearch,
        error: String,
    },
    /// The answer to a periodic presence report: who was seen since the previous one, or everyone
    /// the server knows of after a registration without `presences`.
    PresenceUpdated {
        response: UpdatePresenceResponse,
    },
    TopicsLoaded {
        channel_id: ChannelId,
        topics: Vec<ChannelTopicDto>,
    },
    /// A [`SyncCommand::FetchChannelTopics`] for `channel_id` failed.
    TopicsFailed {
        channel_id: ChannelId,
        error: String,
    },
    /// The result of [`SyncCommand::FetchMedia`] or [`SyncCommand::FetchPublicMedia`].
    MediaFetched {
        url: String,
        result: Result<Vec<u8>, MediaFetchError>,
    },
    /// The result of [`SyncCommand::Send`]: the new message's ID.
    SendFinished {
        local_id: String,
        result: Result<MessageId, SendFailure>,
    },
    /// The result of [`SyncCommand::FindSent`]: the ID of the message, or `None` if it is not
    /// there.
    SentLookedUp {
        local_id: String,
        result: Result<Option<MessageId>, String>,
    },
    /// The result of [`SyncCommand::SendReply`]: the new message's ID.
    ReplyFinished {
        conversation: ConversationKey,
        result: Result<MessageId, String>,
    },
    /// The result of [`SyncCommand::FetchRawMessage`]: the message's Markdown source.
    RawMessageLoaded {
        message_id: MessageId,
        result: Result<String, String>,
    },
    EditMessageFinished {
        message_id: MessageId,
        result: Result<(), String>,
    },
    DeleteMessageFinished {
        message_id: MessageId,
        result: Result<(), String>,
    },
    ReactionFinished {
        message_id: MessageId,
        result: Result<(), String>,
    },
    /// The result of [`SyncCommand::UploadFile`]: the upload's URL, usually relative to the
    /// realm. `filename` is the one given in the command; the error text never holds it.
    FileUploaded {
        key: DraftKey,
        filename: String,
        result: Result<String, String>,
    },
    /// The result of [`SyncCommand::UploadAvatar`] or [`SyncCommand::ResetAvatar`]: the URL of the
    /// user's profile picture from now on, usually relative to the realm.
    AvatarUpdated {
        result: Result<Option<String>, String>,
    },
    /// The result of [`SyncCommand::MarkFlags`] or [`SyncCommand::MarkFlagsForNarrow`].
    /// `message_ids` is empty for the latter, whose messages only the server knows.
    FlagsUpdated {
        message_ids: Vec<MessageId>,
        op: FlagOp,
        flag: String,
        result: Result<(), String>,
    },
    /// The result of [`SyncCommand::UpdateUserTopic`].
    UserTopicUpdated {
        channel_id: ChannelId,
        topic: String,
        previous_policy: VisibilityPolicy,
        result: Result<(), String>,
    },
    /// The result of [`SyncCommand::SubscribeChannel`] or [`SyncCommand::UnsubscribeChannel`];
    /// `subscribed` tells which. The change itself arrives as a `subscription` event.
    ChannelSubscriptionFinished {
        channel_id: ChannelId,
        subscribed: bool,
        result: Result<(), String>,
    },
    /// The result of [`SyncCommand::SetChannelMuted`].
    ChannelMuteUpdated {
        channel_id: ChannelId,
        previous_muted: bool,
        result: Result<(), String>,
    },
    /// The result of [`SyncCommand::PostSubmessage`].
    SubmessagePosted {
        message_id: MessageId,
        result: Result<(), String>,
    },
    ReminderCreated {
        deliver_at: i64,
        result: Result<(), String>,
    },
    /// The queue was garbage-collected, or is being replaced after a server restart. A new
    /// `Registered` follows once re-registration succeeds, and state derived from the old queue
    /// must be replaced. Fetches still in flight or waiting to start are dropped and report
    /// nothing, so callers re-issue the ones they need. Writes keep running and still report
    /// their result.
    QueueExpired,
    /// Registering or polling for events failed. The text comes from [`safe_write_error`],
    /// without any server text. Failed commands have their own signals.
    Error(String),
    /// The credentials do not work any more, or a proxy keeps answering 401, and the supervisor
    /// is stopping: only a new sign-in helps. The text comes from [`safe_write_error`]. The
    /// failures of unfinished commands came before this, and
    /// [`ConnectionState::Offline`] follows.
    AuthFailed(String),
    ConnectionState(ConnectionState),
}

impl fmt::Debug for SyncSignal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Registered {
                response,
                planned_replacement,
            } => {
                zsync_dbg_struct!(f, Registered, non_exhaustive, response => "zulip_feature_level": &response.zulip_feature_level, response => "last_event_id": &response.last_event_id, planned_replacement)
            }
            Self::Event(e) => f.debug_tuple("Event").field(e).finish(),
            Self::HistoryLoaded {
                conversation,
                before_id,
                response,
            } => {
                zsync_dbg_struct!(f, HistoryLoaded, exhaustive, conversation => ConversationIds(conversation), before_id, response => "messages": response.messages.len(), response => "found_oldest": &response.found_oldest, response => "found_newest": &response.found_newest)
            }
            Self::HistoryFailed {
                conversation,
                before_id,
                error,
            } => {
                zsync_dbg_struct!(f, HistoryFailed, exhaustive, conversation => ConversationIds(conversation), before_id, error)
            }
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
            Self::TopicsFailed { channel_id, error } => {
                zsync_dbg_struct!(f, TopicsFailed, exhaustive, channel_id, error)
            }
            Self::FeedLoaded {
                view,
                generation,
                response,
            } => {
                zsync_dbg_struct!(f, FeedLoaded, exhaustive, view, generation, response => "messages": response.messages.len(), response => "found_oldest": &response.found_oldest, response => "found_newest": &response.found_newest)
            }
            Self::RecentDmsLoaded { response } => {
                zsync_dbg_struct!(f, RecentDmsLoaded, exhaustive, response => "messages": response.messages.len(), response => "found_oldest": &response.found_oldest, response => "found_newest": &response.found_newest)
            }
            Self::RecentDmsFailed { error } => {
                zsync_dbg_struct!(f, RecentDmsFailed, exhaustive, error)
            }
            Self::AllOrgSearchFetched { search, response } => {
                zsync_dbg_struct!(f, AllOrgSearchFetched, exhaustive, search, response => "messages": response.messages.len(), response => "found_oldest": &response.found_oldest, response => "found_newest": &response.found_newest)
            }
            Self::AllOrgSearchFetchFailed { search, error } => {
                zsync_dbg_struct!(f, AllOrgSearchFetchFailed, exhaustive, search, error)
            }
            Self::PresenceUpdated { response } => {
                zsync_dbg_struct!(f, PresenceUpdated, exhaustive, response => "presences": response.presences.len(), response => "presence_last_update_id": &response.presence_last_update_id, response => "server_timestamp": &response.server_timestamp)
            }
            Self::TopicsLoaded { channel_id, topics } => {
                zsync_dbg_struct!(f, TopicsLoaded, exhaustive, channel_id, topics => "topics": topics.len())
            }
            Self::MediaFetched { url, result } => {
                zsync_dbg_struct!(f, MediaFetched, exhaustive, url => "url_len": url.len(), result => "result_bytes": result.as_ref().map(Vec::len))
            }
            Self::SendFinished { local_id, result } => {
                zsync_dbg_struct!(f, SendFinished, exhaustive, local_id, result)
            }
            Self::SentLookedUp { local_id, result } => {
                zsync_dbg_struct!(f, SentLookedUp, exhaustive, local_id, result)
            }
            Self::ReplyFinished { result, .. } => {
                zsync_dbg_struct!(f, ReplyFinished, non_exhaustive, result)
            }
            Self::RawMessageLoaded { message_id, result } => {
                zsync_dbg_struct!(f, RawMessageLoaded, exhaustive, message_id, result => "raw_content_len": redacted_len_result(result))
            }
            Self::EditMessageFinished { message_id, result } => {
                zsync_dbg_struct!(f, EditMessageFinished, exhaustive, message_id, result)
            }
            Self::DeleteMessageFinished { message_id, result } => {
                zsync_dbg_struct!(f, DeleteMessageFinished, exhaustive, message_id, result)
            }
            Self::ReactionFinished { message_id, result } => {
                zsync_dbg_struct!(f, ReactionFinished, exhaustive, message_id, result)
            }
            Self::FileUploaded {
                key,
                filename,
                result,
            } => {
                zsync_dbg_struct!(f, FileUploaded, exhaustive, key, filename => "filename_len": filename.len(), result => "url_len": redacted_len_result(result))
            }
            Self::AvatarUpdated { result } => {
                zsync_dbg_struct!(f, AvatarUpdated, exhaustive, result => "has_avatar": result.as_ref().map(Option::is_some))
            }
            Self::FlagsUpdated {
                message_ids,
                op,
                flag,
                result,
            } => {
                zsync_dbg_struct!(f, FlagsUpdated, exhaustive, message_ids => "messages": message_ids.len(), op, flag, result)
            }
            Self::UserTopicUpdated {
                channel_id,
                topic,
                previous_policy,
                result,
            } => {
                zsync_dbg_struct!(f, UserTopicUpdated, exhaustive, channel_id, topic => "topic_len": topic.len(), previous_policy, result)
            }
            Self::ChannelSubscriptionFinished {
                channel_id,
                subscribed,
                result,
            } => zsync_dbg_struct!(
                f,
                ChannelSubscriptionFinished,
                exhaustive,
                channel_id,
                subscribed,
                result
            ),
            Self::ChannelMuteUpdated {
                channel_id,
                previous_muted,
                result,
            } => zsync_dbg_struct!(
                f,
                ChannelMuteUpdated,
                exhaustive,
                channel_id,
                previous_muted,
                result
            ),
            Self::SubmessagePosted { message_id, result } => {
                zsync_dbg_struct!(f, SubmessagePosted, exhaustive, message_id, result)
            }
            Self::ReminderCreated { deliver_at, result } => {
                zsync_dbg_struct!(f, ReminderCreated, exhaustive, deliver_at, result)
            }
            Self::QueueExpired => f.write_str("QueueExpired"),
            Self::Error(err) => f.debug_tuple("Error").field(err).finish(),
            Self::AuthFailed(err) => f.debug_tuple("AuthFailed").field(err).finish(),
            Self::ConnectionState(state) => f.debug_tuple("ConnectionState").field(state).finish(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error("supervisor for this account has stopped")]
    Stopped,
}

/// The signal channel shared by all supervisors.
pub type SignalSender = mpsc::UnboundedSender<(AccountId, SyncSignal)>;

/// Delay before reconnect attempt `attempt` (1-based): `min_backoff * 2^(attempt - 1)`
/// capped at `max_backoff`, scaled into `[50%, 100%]` by `unit` in `[0, 1)`.
pub fn backoff_delay(attempt: u32, config: &SyncConfig, unit: f64) -> Duration {
    let exp = attempt.saturating_sub(1).min(20);
    let base = config
        .min_backoff
        .saturating_mul(1u32 << exp)
        .min(config.max_backoff)
        .max(config.min_backoff.min(config.max_backoff));
    base.mul_f64(0.5 + 0.5 * unit.clamp(0.0, 1.0))
}

/// The wait before retrying. A server `Retry-After` is used as given but kept within
/// `[min_backoff, max_backoff]`, so `Retry-After: 0` cannot make the loop spin. Without one,
/// the jittered [`backoff_delay`] applies.
fn retry_delay(attempt: u32, retry_after: Option<u64>, config: &SyncConfig, unit: f64) -> Duration {
    match retry_after {
        Some(secs) => Duration::from_secs(secs)
            .max(config.min_backoff)
            .min(config.max_backoff),
        None => backoff_delay(attempt, config, unit),
    }
}

/// How long to hold back fetches after a 429: until `Retry-After` has passed, within
/// `[min_backoff, 10 min]`, so neither 0 nor a huge value from the server gets its way.
fn fetch_pause(retry_after: Option<u64>, config: &SyncConfig) -> Duration {
    Duration::from_secs(retry_after.unwrap_or(0))
        .min(MAX_FETCH_PAUSE)
        .max(config.min_backoff)
}

/// The HTTP timeout for `GET /events`: the server's long-poll timeout, clamped so a hostile
/// value can neither overflow nor hang the loop, plus `padding`.
fn longpoll_timeout(server_secs: u64, padding: Duration) -> Duration {
    let secs = server_secs.clamp(MIN_LONGPOLL_TIMEOUT_SECS, MAX_LONGPOLL_TIMEOUT_SECS);
    Duration::from_secs(secs).saturating_add(padding)
}

/// The time between presence reports: `configured`, else what the server asks for, clamped.
fn presence_interval(server_secs: Option<u64>, configured: Option<Duration>) -> Duration {
    configured.unwrap_or_else(|| {
        let secs = server_secs.unwrap_or(DEFAULT_PRESENCE_INTERVAL_SECS);
        Duration::from_secs(secs.clamp(MIN_PRESENCE_INTERVAL_SECS, MAX_PRESENCE_INTERVAL_SECS))
    })
}

/// xorshift64* for backoff jitter; not for anything security-related.
struct Jitter(u64);

impl Jitter {
    fn seeded(salt: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9e37_79b9_7f4a_7c15);
        let mut seed = nanos ^ 0x2545_f491_4f6c_dd1d;
        for b in salt.bytes() {
            seed = seed.rotate_left(5) ^ u64::from(b);
        }
        Self(seed.max(1))
    }

    fn next_unit(&mut self) -> f64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// Handle to one Account's supervisor task.
#[derive(Debug)]
pub struct AccountSupervisor {
    commands: mpsc::UnboundedSender<SyncCommand>,
    task: JoinHandle<()>,
}

impl AccountSupervisor {
    /// Starts the supervisor loop on the current Tokio runtime.
    pub fn spawn(
        account: AccountId,
        client: ZulipClient,
        register: RegisterRequest,
        config: SyncConfig,
        signals: SignalSender,
    ) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let task = tokio::spawn(
            Loop {
                jitter: Jitter::seeded(account.as_str()),
                account,
                client,
                register,
                config,
                commands: rx,
                signals,
                pages: Lane::new(MAX_INFLIGHT_PAGES, MAX_WAITING),
                media: Lane::new(MAX_INFLIGHT_MEDIA, MAX_WAITING),
                topics: Lane::new(MAX_INFLIGHT_TOPICS, MAX_WAITING_TOPICS),
                writes: Lane::new(MAX_INFLIGHT_WRITES, MAX_WAITING),
                channel_writes: Lane::new(MAX_INFLIGHT_CHANNEL_WRITES, MAX_WAITING),
                star_writes: Lane::new(MAX_INFLIGHT_STAR_WRITES, MAX_WAITING),
                presence: Presence::default(),
                queue_id: None,
                feature_level: None,
                fetches_paused_until: None,
                unconfirmed_401s: 0,
            }
            .run(),
        );
        Self { commands: tx, task }
    }

    pub fn send(&self, command: SyncCommand) -> Result<(), SyncError> {
        self.commands.send(command).map_err(|_| SyncError::Stopped)
    }

    pub fn is_finished(&self) -> bool {
        self.task.is_finished()
    }

    /// Whether the loop stopped taking commands: [`send`](Self::send) fails from now on. True
    /// before [`SyncSignal::AuthFailed`] is sent.
    pub fn is_stopped(&self) -> bool {
        self.commands.is_closed()
    }

    /// Asks the loop to abort its fetches and writes, delete its queue, and stop, then waits
    /// for it.
    pub async fn shutdown(self) {
        let _ = self.commands.send(SyncCommand::Shutdown);
        let _ = self.task.await;
    }
}

/// Errors that retrying cannot fix. [`ApiError::ProxyUnauthorized`] is not one until it repeats;
/// see [`MAX_UNCONFIRMED_401S`].
fn is_fatal(err: &ApiError) -> bool {
    matches!(
        err,
        ApiError::Unauthorized | ApiError::UnsupportedFeatureLevel { .. } | ApiError::InvalidUrl(_)
    )
}

enum Flow {
    Continue,
    Stop,
}

/// What [`Loop::deliver`] found in a batch of events.
#[derive(Default)]
struct Delivered {
    /// At least one event that is new and not a heartbeat.
    any: bool,
    /// A `restart` event that does not name the feature level the queue was registered at.
    upgraded: bool,
}

/// An HTTP 429 a fetch ran into, with its `Retry-After` in seconds.
struct RateLimit(Option<u64>);

/// What is left to do after a task has ended.
struct Ended {
    /// The failure to report for a task that was aborted or panicked before reporting.
    unreported: Option<SyncSignal>,
    rate_limit: Option<RateLimit>,
}

/// Commands of one kind: the tasks running them, up to a limit, and the ones waiting for room.
struct Lane {
    max_running: usize,
    max_waiting: usize,
    /// Each task sends its own signal as its last step. Dropping the set aborts them.
    running: JoinSet<Option<RateLimit>>,
    /// The failure to report for each running task if it never gets to report itself.
    if_cut_off: HashMap<task::Id, SyncSignal>,
    /// Commands to start once there is room, oldest first.
    waiting: VecDeque<SyncCommand>,
}

impl Lane {
    fn new(max_running: usize, max_waiting: usize) -> Self {
        Self {
            max_running,
            max_waiting,
            running: JoinSet::new(),
            if_cut_off: HashMap::new(),
            waiting: VecDeque::new(),
        }
    }

    /// Whether too many commands are waiting to accept another.
    fn is_full(&self) -> bool {
        self.waiting.len() >= self.max_waiting
    }

    /// Starts waiting commands with `run` while there is room.
    fn start<F>(&mut self, run: impl Fn(SyncCommand) -> F)
    where
        F: Future<Output = Option<RateLimit>> + Send + 'static,
    {
        while self.running.len() < self.max_running
            && let Some(command) = self.waiting.pop_front()
        {
            let if_cut_off = cut_off_while_running(&command);
            let id = self.running.spawn(run(command)).id();
            if let Some(signal) = if_cut_off {
                self.if_cut_off.insert(id, signal);
            }
        }
    }

    /// Waits for a task to end, freeing its room. `None` when no task is running.
    async fn next_ended(&mut self) -> Option<Ended> {
        let joined = self.running.join_next_with_id().await?;
        Some(self.ended(joined))
    }

    fn ended(&mut self, joined: Result<(task::Id, Option<RateLimit>), JoinError>) -> Ended {
        match joined {
            Ok((id, rate_limit)) => {
                self.if_cut_off.remove(&id);
                Ended {
                    unreported: None,
                    rate_limit,
                }
            }
            Err(err) => Ended {
                unreported: self.if_cut_off.remove(&err.id()),
                rate_limit: None,
            },
        }
    }

    /// Aborts every task and forgets the waiting commands, without reporting any of them.
    fn abort(&mut self) {
        self.running.abort_all();
        self.if_cut_off.clear();
        self.waiting.clear();
    }

    /// Aborts every task and returns the failures of all commands that have not reported.
    async fn cut_off(&mut self) -> Vec<SyncSignal> {
        self.running.abort_all();
        let mut signals = Vec::new();
        // A task that finished before the abort has reported its real result already.
        while let Some(ended) = self.next_ended().await {
            signals.extend(ended.unreported);
        }
        signals.extend(self.waiting.drain(..).filter_map(|c| failure(&c, CUT_OFF)));
        signals
    }
}

/// Periodic `POST /users/me/presence` for the current queue.
#[derive(Default)]
struct Presence {
    /// The Organization turned presence off, or the server refused this Account's reports.
    disabled: bool,
    /// The connection is down. Reports that come due meanwhile go out once it is back.
    paused: bool,
    interval: Duration,
    /// What the server has told this client already; see [`UpdatePresenceRequest::last_update_id`].
    last_update_id: i64,
    /// When the next report is due. `None` without a queue, while a report is in flight, and when
    /// disabled.
    due: Option<Instant>,
    /// The end of the last `Retry-After`. No report goes out before it.
    not_before: Option<Instant>,
    /// Holds at most one request. Dropping the set aborts it.
    in_flight: JoinSet<Result<UpdatePresenceResponse, ApiError>>,
    sent_at: Option<Instant>,
    /// A queue was registered before. Only the first registration counts as activity.
    registered_once: bool,
    last_activity: Option<Instant>,
    activity_since_ping: bool,
}

impl Presence {
    /// Starts reporting for a newly registered queue. A planned replacement goes on where the old
    /// queue was. Any other queue starts with a report at once, or after the last `Retry-After`. The
    /// first one of the supervisor says that the user is active, because somebody has just started
    /// the app or signed in. Later ones follow a lost connection or an expired queue, which nobody
    /// has to be there for.
    fn begin(&mut self, reg: &RegisterResponse, planned_replacement: bool, config: &SyncConfig) {
        if !std::mem::replace(&mut self.registered_once, true) {
            self.activity_since_ping = true;
        }
        self.disabled = reg.realm_presence_disabled.unwrap_or(false);
        self.interval = presence_interval(
            reg.server_presence_ping_interval_seconds,
            config.presence_poll_interval,
        );
        self.paused = false;
        let registered_at = reg.presence_last_update_id.unwrap_or(ALL_PRESENCES);
        if self.disabled {
            self.stop();
            return;
        }
        let now = Instant::now();
        if planned_replacement {
            // A lower ID than the one already reached means that the server started over.
            if self.last_update_id < 0 || (0..self.last_update_id).contains(&registered_at) {
                self.last_update_id = registered_at;
            }
            if self.in_flight.is_empty() {
                self.due = Some(self.earliest(self.due.unwrap_or(now).min(now + self.interval)));
            }
        } else {
            self.last_update_id = registered_at;
            self.due = Some(self.earliest(now));
        }
    }

    /// `now`, or the end of the last `Retry-After` if that is later.
    fn earliest(&self, now: Instant) -> Instant {
        self.not_before.map_or(now, |at| at.max(now))
    }

    /// Reports again after an outage that the queue survived, at once unless the server asked to
    /// wait. The computer may have been asleep, which the app's clock does not count, and the
    /// server's time in the answer corrects for that.
    fn resume(&mut self) {
        self.paused = false;
        if self.due.is_some() {
            self.due = Some(self.earliest(Instant::now()));
        }
    }

    /// Aborts the request in flight, if any, and makes the next one due at once in its place.
    fn interrupt(&mut self) {
        if !self.in_flight.is_empty() {
            self.in_flight = JoinSet::new();
            self.due = Some(self.earliest(Instant::now()));
        }
    }

    /// Stops reporting until the next [`begin`](Self::begin).
    fn stop(&mut self) {
        self.in_flight = JoinSet::new();
        self.due = None;
        self.last_update_id = ALL_PRESENCES;
    }

    fn note_activity(&mut self) {
        self.last_activity = Some(Instant::now());
        self.activity_since_ping = true;
    }

    /// When to call [`send`](Self::send) next.
    fn next_due(&self) -> Option<Instant> {
        self.due.filter(|_| !self.paused)
    }

    /// Whether the report sent at `now` says `active`: there was activity within
    /// [`ACTIVE_AFTER_INPUT`], or since the previous report and within one interval. Without that
    /// limit, input from before a long outage would count when the connection is back.
    fn take_active(&mut self, now: Instant) -> bool {
        let since_ping = std::mem::take(&mut self.activity_since_ping);
        let Some(at) = self.last_activity else {
            // The start of the app, if anything.
            return since_ping;
        };
        let age = now.duration_since(at);
        age < ACTIVE_AFTER_INPUT || (since_ping && age <= ACTIVE_AFTER_INPUT.max(self.interval))
    }

    fn send(&mut self, client: ZulipClient) {
        let now = Instant::now();
        let active = self.take_active(now);
        let request = UpdatePresenceRequest {
            status: if active {
                PresenceStatusParam::Active
            } else {
                PresenceStatusParam::Idle
            },
            ping_only: false,
            new_user_input: active,
            last_update_id: Some(self.last_update_id),
            history_limit_days: None,
        };
        self.due = None;
        self.sent_at = Some(now);
        self.in_flight
            .spawn(async move { client.update_presence(&request).await });
    }

    /// Takes the end of a request and schedules the next one. Returns the answer to report.
    /// Failures are only logged: the event long-poll tells whether the server is reachable.
    fn finish(
        &mut self,
        joined: Result<Result<UpdatePresenceResponse, ApiError>, JoinError>,
        config: &SyncConfig,
    ) -> Option<UpdatePresenceResponse> {
        let now = Instant::now();
        let next = self.sent_at.map_or(now, |at| at + self.interval).max(now);
        self.due = Some(next);
        match joined {
            Ok(Ok(response)) => {
                if let Some(id) = response.presence_last_update_id {
                    self.last_update_id = id;
                }
                return Some(response);
            }
            Ok(Err(err)) => {
                tracing::debug!(error = %safe_write_error(&err), "presence report failed");
                match err {
                    // Bots get these, since only human users have presence.
                    ApiError::Http {
                        status: 400 | 403, ..
                    } => {
                        self.disabled = true;
                        self.due = None;
                    }
                    ApiError::RateLimited { retry_after_secs } => {
                        let until = now + fetch_pause(retry_after_secs, config);
                        self.not_before = Some(until);
                        self.due = Some(next.max(until));
                    }
                    _ => {}
                }
            }
            Err(_) => tracing::warn!("presence report panicked"),
        }
        None
    }
}

struct Loop {
    account: AccountId,
    client: ZulipClient,
    register: RegisterRequest,
    config: SyncConfig,
    commands: mpsc::UnboundedReceiver<SyncCommand>,
    signals: SignalSender,
    jitter: Jitter,
    /// `FetchHistory`, `FetchFeed`, `FetchRecentDms`, and `FetchAllOrgSearch`. A queue expiry
    /// aborts this lane and the two below, since their results would land after the new snapshot.
    pages: Lane,
    /// `FetchMedia` and `FetchPublicMedia`.
    media: Lane,
    /// `FetchChannelTopics`.
    topics: Lane,
    /// Every other command. A queue expiry leaves this lane alone so each write still reports
    /// its result; shutdown aborts it.
    writes: Lane,
    /// `SubscribeChannel`, `UnsubscribeChannel`, `SetChannelMuted`, and `UpdateUserTopic`, one at
    /// a time. A queue expiry leaves this lane alone too.
    channel_writes: Lane,
    /// `MarkFlags` and `MarkFlagsForNarrow` for `"starred"`, one at a time in FIFO order so rapid
    /// star toggles settle at the last choice without blocking channel writes. A queue expiry
    /// leaves this lane alone too.
    star_writes: Lane,
    presence: Presence,
    /// The queue whose events are being read, if any.
    queue_id: Option<String>,
    /// The server's level at the last registration.
    feature_level: Option<u32>,
    /// Set after a fetch from the realm got a 429. No fetch starts before this time.
    fetches_paused_until: Option<Instant>,
    /// HTTP 401 answers in a row that did not come from Zulip.
    unconfirmed_401s: u32,
}

/// The message a history query is anchored at, which is the oldest one loaded when it asks for an
/// older page.
fn before_id(query: &GetMessagesQuery) -> Option<MessageId> {
    match query.anchor {
        Anchor::Message(id) => Some(MessageId(id)),
        _ => None,
    }
}

/// The signal that reports `command` as failed with `error`, or `None` for the commands that
/// report nothing.
fn failure(command: &SyncCommand, error: &str) -> Option<SyncSignal> {
    let err = || error.to_owned();
    Some(match command {
        SyncCommand::FetchHistory {
            conversation,
            query,
        } => SyncSignal::HistoryFailed {
            conversation: conversation.clone(),
            before_id: before_id(query),
            error: err(),
        },
        SyncCommand::FetchFeed {
            view, generation, ..
        } => SyncSignal::FeedFailed {
            view: view.clone(),
            generation: *generation,
            error: err(),
        },
        SyncCommand::FetchRecentDms { .. } => SyncSignal::RecentDmsFailed { error: err() },
        SyncCommand::FetchAllOrgSearch { search, .. } => SyncSignal::AllOrgSearchFetchFailed {
            search: search.clone(),
            error: err(),
        },
        SyncCommand::FetchChannelTopics { channel_id, .. } => SyncSignal::TopicsFailed {
            channel_id: *channel_id,
            error: err(),
        },
        SyncCommand::FetchMedia { url } | SyncCommand::FetchPublicMedia { url } => {
            SyncSignal::MediaFetched {
                url: url.clone(),
                result: Err(MediaFetchError::transient(error)),
            }
        }
        SyncCommand::Send { request } => SyncSignal::SendFinished {
            local_id: request.local_id.clone().unwrap_or_default(),
            result: Err(SendFailure::NotSent {
                error: err(),
                retry_after_secs: None,
            }),
        },
        SyncCommand::FindSent { lookup } => SyncSignal::SentLookedUp {
            local_id: lookup.local_id.clone(),
            result: Err(err()),
        },
        SyncCommand::SendReply { conversation, .. } => SyncSignal::ReplyFinished {
            conversation: conversation.clone(),
            result: Err(err()),
        },
        SyncCommand::FetchRawMessage { message_id } => SyncSignal::RawMessageLoaded {
            message_id: *message_id,
            result: Err(err()),
        },
        SyncCommand::EditMessage { message_id, .. } => SyncSignal::EditMessageFinished {
            message_id: *message_id,
            result: Err(err()),
        },
        SyncCommand::DeleteMessage { message_id } => SyncSignal::DeleteMessageFinished {
            message_id: *message_id,
            result: Err(err()),
        },
        SyncCommand::ToggleReaction { message_id, .. } => SyncSignal::ReactionFinished {
            message_id: *message_id,
            result: Err(err()),
        },
        SyncCommand::UploadFile { key, filename, .. } => SyncSignal::FileUploaded {
            key: key.clone(),
            filename: filename.clone(),
            result: Err(err()),
        },
        SyncCommand::UploadAvatar { .. } | SyncCommand::ResetAvatar => {
            SyncSignal::AvatarUpdated { result: Err(err()) }
        }
        SyncCommand::MarkFlags {
            message_ids,
            op,
            flag,
        } => SyncSignal::FlagsUpdated {
            message_ids: message_ids.clone(),
            op: *op,
            flag: flag.clone(),
            result: Err(err()),
        },
        SyncCommand::MarkFlagsForNarrow { request } => SyncSignal::FlagsUpdated {
            message_ids: Vec::new(),
            op: request.op,
            flag: request.flag.clone(),
            result: Err(err()),
        },
        SyncCommand::UpdateUserTopic {
            channel_id,
            topic,
            previous_policy,
            ..
        } => SyncSignal::UserTopicUpdated {
            channel_id: *channel_id,
            topic: topic.clone(),
            previous_policy: *previous_policy,
            result: Err(err()),
        },
        SyncCommand::SubscribeChannel { channel_id, .. } => {
            SyncSignal::ChannelSubscriptionFinished {
                channel_id: *channel_id,
                subscribed: true,
                result: Err(err()),
            }
        }
        SyncCommand::UnsubscribeChannel { channel_id, .. } => {
            SyncSignal::ChannelSubscriptionFinished {
                channel_id: *channel_id,
                subscribed: false,
                result: Err(err()),
            }
        }
        SyncCommand::SetChannelMuted {
            channel_id,
            previous_muted,
            ..
        } => SyncSignal::ChannelMuteUpdated {
            channel_id: *channel_id,
            previous_muted: *previous_muted,
            result: Err(err()),
        },
        SyncCommand::PostSubmessage { message_id, .. } => SyncSignal::SubmessagePosted {
            message_id: *message_id,
            result: Err(err()),
        },
        SyncCommand::CreateReminder { deliver_at, .. } => SyncSignal::ReminderCreated {
            deliver_at: *deliver_at,
            result: Err(err()),
        },
        SyncCommand::SetTyping { .. } | SyncCommand::ReportActivity | SyncCommand::Shutdown => {
            return None;
        }
    })
}

/// [`failure`] for a `command` that was started and then stopped. A message can have reached the
/// server by then.
fn cut_off_while_running(command: &SyncCommand) -> Option<SyncSignal> {
    match command {
        SyncCommand::Send { request } => Some(SyncSignal::SendFinished {
            local_id: request.local_id.clone().unwrap_or_default(),
            result: Err(SendFailure::Unknown {
                error: CUT_OFF.to_owned(),
            }),
        }),
        _ => failure(command, CUT_OFF),
    }
}

/// What an error of `POST /messages` says about the message. Only an answer that Zulip itself gives
/// instead of sending counts as a refusal, and only a request that did not reach Zulip, or that it
/// turned away before looking at the message, as not sent. After anything else the message may be
/// there.
fn send_failure(err: &ApiError) -> SendFailure {
    let error = safe_write_error(err);
    let not_sent = |retry_after_secs| SendFailure::NotSent {
        error: error.clone(),
        retry_after_secs,
    };
    match err {
        ApiError::Connect(_)
        | ApiError::Unauthorized
        | ApiError::ProxyUnauthorized
        | ApiError::Redirect { .. } => not_sent(None),
        ApiError::RateLimited { retry_after_secs } => not_sent(*retry_after_secs),
        // The first request with this key is still running.
        ApiError::Http {
            code: Some(code), ..
        } if code == IDEMPOTENCY_KEY_IN_USE => SendFailure::Unknown { error },
        // 408 comes from a proxy that may have passed the request on.
        ApiError::Http {
            status: 400..=407 | 409..=499,
            ..
        }
        | ApiError::InvalidUrl(_)
        | ApiError::UnsupportedFeatureLevel { .. } => SendFailure::Refused { error },
        ApiError::Http { .. }
        | ApiError::Transport(_)
        | ApiError::BodyTooLarge { .. }
        | ApiError::BadEventQueueId { .. } => SendFailure::Unknown { error },
    }
}

/// Runs one fetch and reports it, returning the realm's rate limit if it ran into it. The
/// server's error text can quote a search query or a Topic name, so failures go through
/// [`safe_write_error`]. A closed signal channel just drops the result.
async fn run_fetch(
    client: ZulipClient,
    account: AccountId,
    signals: SignalSender,
    command: SyncCommand,
) -> Option<RateLimit> {
    let (signal, err) = match command {
        SyncCommand::FetchHistory {
            conversation,
            query,
        } => match client.get_messages(&query).await {
            Ok(response) => (
                SyncSignal::HistoryLoaded {
                    conversation,
                    before_id: before_id(&query),
                    response,
                },
                None,
            ),
            Err(err) => (
                SyncSignal::HistoryFailed {
                    conversation,
                    before_id: before_id(&query),
                    error: safe_write_error(&err),
                },
                Some(err),
            ),
        },
        SyncCommand::FetchFeed {
            view,
            generation,
            query,
        } => match client.get_messages(&query).await {
            Ok(response) => (
                SyncSignal::FeedLoaded {
                    view,
                    generation,
                    response,
                },
                None,
            ),
            Err(err) => (
                SyncSignal::FeedFailed {
                    view,
                    generation,
                    error: safe_write_error(&err),
                },
                Some(err),
            ),
        },
        SyncCommand::FetchRecentDms { query } => match client.get_messages(&query).await {
            Ok(response) => (SyncSignal::RecentDmsLoaded { response }, None),
            Err(err) => (
                SyncSignal::RecentDmsFailed {
                    error: safe_write_error(&err),
                },
                Some(err),
            ),
        },
        SyncCommand::FetchAllOrgSearch { search, request } => {
            match client.get_messages(&request).await {
                Ok(response) => (SyncSignal::AllOrgSearchFetched { search, response }, None),
                Err(err) => (
                    SyncSignal::AllOrgSearchFetchFailed {
                        search,
                        error: safe_write_error(&err),
                    },
                    Some(err),
                ),
            }
        }
        SyncCommand::FetchChannelTopics {
            channel_id,
            allow_empty_topic_name,
        } => match client
            .get_channel_topics(channel_id.0, allow_empty_topic_name)
            .await
        {
            Ok(resp) => (
                SyncSignal::TopicsLoaded {
                    channel_id,
                    topics: resp.topics,
                },
                None,
            ),
            Err(err) => (
                SyncSignal::TopicsFailed {
                    channel_id,
                    error: safe_write_error(&err),
                },
                Some(err),
            ),
        },
        SyncCommand::FetchMedia { url } => {
            let result = client.fetch_authorized_bytes(&url).await;
            media_fetched(url, result)
        }
        SyncCommand::FetchPublicMedia { url } => {
            let result = client.fetch_public_media_bytes(&url).await;
            // The URL can name any host, such as an emoji CDN, whose rate limit says nothing
            // about the realm's.
            (media_fetched(url, result).0, None)
        }
        _ => return None,
    };
    let _ = signals.send((account, signal));
    match err {
        Some(ApiError::RateLimited { retry_after_secs }) => Some(RateLimit(retry_after_secs)),
        _ => None,
    }
}

/// The report for a media download, and its error.
fn media_fetched(url: String, result: Result<Vec<u8>, ApiError>) -> (SyncSignal, Option<ApiError>) {
    let (result, err) = match result {
        Ok(bytes) => (Ok(bytes), None),
        Err(err) => (Err(MediaFetchError::from(&err)), Some(err)),
    };
    (SyncSignal::MediaFetched { url, result }, err)
}

/// A description of a failed request (a write, a fetch, or the event loop's own) that is safe
/// to show and log.
///
/// It holds the error kind, the HTTP status, and the server's error code, which `zapi`
/// limits to identifier characters. The server's message text is left out because it can
/// quote request data such as filenames or message content, and transport and URL errors
/// are reduced to fixed text so no URL, credential, or local path can appear.
pub fn safe_write_error(err: &ApiError) -> String {
    match err {
        ApiError::UnsupportedFeatureLevel { found, minimum } => {
            format!("server feature level {found} is below the supported minimum {minimum}")
        }
        ApiError::BadEventQueueId { .. } => "event queue expired".to_owned(),
        ApiError::RateLimited {
            retry_after_secs: Some(secs),
        } => format!("rate limited (retry after {secs} s)"),
        ApiError::RateLimited {
            retry_after_secs: None,
        } => "rate limited".to_owned(),
        ApiError::Unauthorized => "unauthorized".to_owned(),
        ApiError::ProxyUnauthorized => "HTTP 401 from a proxy".to_owned(),
        ApiError::Redirect { status } => format!("HTTP {status} redirect refused"),
        ApiError::BodyTooLarge { .. } => "response too large".to_owned(),
        ApiError::Http {
            status,
            code: Some(code),
            ..
        } => format!("HTTP {status} ({code})"),
        ApiError::Http {
            status, code: None, ..
        } => format!("HTTP {status}"),
        ApiError::Connect(_) => "could not connect".to_owned(),
        ApiError::Transport(_) => "network error".to_owned(),
        ApiError::InvalidUrl(_) => "invalid URL".to_owned(),
    }
}

/// Runs one write and reports it. Every error text goes through [`safe_write_error`].
/// `SetTyping` reports nothing and only logs a failure. A closed signal channel just drops the
/// result. The return value is always `None`: rate limits hold back fetches, never writes.
async fn run_write(
    client: ZulipClient,
    account: AccountId,
    signals: SignalSender,
    command: SyncCommand,
) -> Option<RateLimit> {
    let write_err = |err: ApiError| safe_write_error(&err);
    let signal = match command {
        SyncCommand::Send { request } => {
            let result = client
                .send_message(&request)
                .await
                .map(|resp| MessageId(resp.id))
                .map_err(|err| send_failure(&err));
            SyncSignal::SendFinished {
                local_id: request.local_id.unwrap_or_default(),
                result,
            }
        }
        SyncCommand::FindSent { lookup } => {
            let result = client.get_messages(&lookup.query).await;
            SyncSignal::SentLookedUp {
                result: result.map_err(write_err).map(|page| {
                    page.messages
                        .iter()
                        .find(|m| lookup.matches(MessageId(m.id), m.timestamp, &m.content))
                        .map(|m| MessageId(m.id))
                }),
                local_id: lookup.local_id,
            }
        }
        SyncCommand::SendReply {
            conversation,
            request,
        } => {
            let result = client
                .send_message(&request)
                .await
                .map(|resp| MessageId(resp.id))
                .map_err(write_err);
            SyncSignal::ReplyFinished {
                conversation,
                result,
            }
        }
        SyncCommand::FetchRawMessage { message_id } => {
            let result = client
                .get_raw_message(message_id.0)
                .await
                .map(|resp| resp.raw_content)
                .map_err(write_err);
            SyncSignal::RawMessageLoaded { message_id, result }
        }
        SyncCommand::EditMessage {
            message_id,
            request,
        } => {
            let result = client
                .update_message(message_id.0, &request)
                .await
                .map_err(write_err);
            SyncSignal::EditMessageFinished { message_id, result }
        }
        SyncCommand::DeleteMessage { message_id } => {
            let result = client.delete_message(message_id.0).await.map_err(write_err);
            SyncSignal::DeleteMessageFinished { message_id, result }
        }
        SyncCommand::ToggleReaction {
            message_id,
            add,
            request,
        } => {
            let result = if add {
                client.add_reaction(message_id.0, &request).await
            } else {
                client.remove_reaction(message_id.0, &request).await
            }
            .map_err(write_err);
            SyncSignal::ReactionFinished { message_id, result }
        }
        SyncCommand::UploadFile {
            key,
            filename,
            bytes,
        } => {
            let result = client
                .upload_file(&filename, bytes)
                .await
                .map(|resp| resp.url)
                .map_err(write_err);
            SyncSignal::FileUploaded {
                key,
                filename,
                result,
            }
        }
        SyncCommand::UploadAvatar { filename, bytes } => {
            let result = client
                .upload_avatar(&filename, bytes)
                .await
                .map(|resp| resp.avatar_url)
                .map_err(write_err);
            SyncSignal::AvatarUpdated { result }
        }
        SyncCommand::ResetAvatar => {
            let result = client
                .delete_avatar()
                .await
                .map(|resp| resp.avatar_url)
                .map_err(write_err);
            SyncSignal::AvatarUpdated { result }
        }
        SyncCommand::SetTyping { request } => {
            if let Err(err) = client.set_typing(&request).await {
                tracing::debug!(error = %write_err(err), "typing notification failed");
            }
            return None;
        }
        SyncCommand::MarkFlags {
            message_ids,
            op,
            flag,
        } => {
            let ids: Vec<u64> = message_ids.iter().map(|id| id.0).collect();
            let result = client
                .update_message_flags(&ids, op, &flag)
                .await
                .map_err(write_err);
            SyncSignal::FlagsUpdated {
                message_ids,
                op,
                flag,
                result,
            }
        }
        SyncCommand::MarkFlagsForNarrow { request } => {
            let op = request.op;
            let flag = request.flag.clone();
            let result = mark_flags_for_narrow(&client, request)
                .await
                .map_err(write_err);
            SyncSignal::FlagsUpdated {
                message_ids: Vec::new(),
                op,
                flag,
                result,
            }
        }
        SyncCommand::UpdateUserTopic {
            channel_id,
            topic,
            policy,
            previous_policy,
        } => {
            let result = client
                .update_user_topic(channel_id.0, &topic, policy.as_api())
                .await
                .map_err(write_err);
            SyncSignal::UserTopicUpdated {
                channel_id,
                topic,
                previous_policy,
                result,
            }
        }
        cmd @ (SyncCommand::SubscribeChannel { .. } | SyncCommand::UnsubscribeChannel { .. }) => {
            let (channel_id, name, subscribed) = match cmd {
                SyncCommand::SubscribeChannel { channel_id, name } => (channel_id, name, true),
                SyncCommand::UnsubscribeChannel { channel_id, name } => (channel_id, name, false),
                _ => return None,
            };
            let result = if subscribed {
                client.subscribe_channel(&name).await
            } else {
                client.unsubscribe_channel(&name).await
            }
            .map_err(write_err);
            SyncSignal::ChannelSubscriptionFinished {
                channel_id,
                subscribed,
                result,
            }
        }
        SyncCommand::SetChannelMuted {
            channel_id,
            muted,
            previous_muted,
        } => {
            let result = client
                .set_channel_muted(channel_id.0, muted)
                .await
                .map_err(write_err);
            SyncSignal::ChannelMuteUpdated {
                channel_id,
                previous_muted,
                result,
            }
        }
        SyncCommand::PostSubmessage {
            message_id,
            msg_type,
            content,
        } => {
            let result = client
                .post_submessage(message_id.0, &msg_type, &content)
                .await
                .map_err(write_err);
            SyncSignal::SubmessagePosted { message_id, result }
        }
        SyncCommand::CreateReminder {
            message_id,
            deliver_at,
        } => {
            let result = client
                .create_reminder(message_id.0, deliver_at)
                .await
                .map_err(write_err);
            SyncSignal::ReminderCreated { deliver_at, result }
        }
        _ => return None,
    };
    let _ = signals.send((account, signal));
    None
}

/// Sends `request`, then keeps paging forward while the server reports matching messages
/// after the last one it processed. Paging stops after [`MAX_FLAG_NARROW_PAGES`] requests,
/// when the request does not look forward (`num_after` is 0), or when the server stops
/// moving forward, so a server that repeats itself cannot loop forever.
async fn mark_flags_for_narrow(
    client: &ZulipClient,
    mut request: FlagsForNarrowRequest,
) -> Result<(), ApiError> {
    let mut cursor: Option<u64> = None;
    for _ in 0..MAX_FLAG_NARROW_PAGES {
        let resp = client.update_message_flags_for_narrow(&request).await?;
        if resp.found_newest || request.num_after == 0 {
            return Ok(());
        }
        match resp.last_processed_id {
            Some(last) if cursor.is_none_or(|prev| last > prev) => {
                cursor = Some(last);
                request.anchor = Anchor::Message(last);
                request.include_anchor = false;
                // Messages before the cursor were handled by an earlier page.
                request.num_before = 0;
            }
            _ => {
                tracing::debug!("flags-for-narrow paging stopped without reaching the newest");
                return Ok(());
            }
        }
    }
    tracing::debug!(
        pages = MAX_FLAG_NARROW_PAGES,
        "flags-for-narrow paging hit its page limit"
    );
    Ok(())
}

impl Loop {
    fn emit(&self, signal: SyncSignal) -> Flow {
        match self.signals.send((self.account.clone(), signal)) {
            Ok(()) => Flow::Continue,
            Err(_) => Flow::Stop,
        }
    }

    /// Aborts every fetch task and forgets the waiting ones.
    fn abort_fetches(&mut self) {
        self.pages.abort();
        self.media.abort();
        self.topics.abort();
    }

    /// Aborts every fetch and write task and forgets the waiting ones. Presence reports end too.
    fn abort_tasks(&mut self) {
        self.abort_fetches();
        self.writes.abort();
        self.channel_writes.abort();
        self.star_writes.abort();
        self.presence.stop();
    }

    /// Reports a failure for every command that has not finished, before the loop stops on its
    /// own. Commands sent from now on are refused by [`AccountSupervisor::send`].
    async fn fail_unfinished(&mut self) {
        self.commands.close();
        self.presence.stop();
        let mut signals = Vec::new();
        for lane in [
            &mut self.writes,
            &mut self.channel_writes,
            &mut self.star_writes,
            &mut self.pages,
            &mut self.topics,
            &mut self.media,
        ] {
            signals.extend(lane.cut_off().await);
        }
        // Accepted by the channel but not looked at yet.
        while let Some(command) = self.commands.recv().await {
            signals.extend(failure(&command, CUT_OFF));
        }
        for signal in signals {
            let _ = self.emit(signal);
        }
    }

    /// Starts waiting commands while there is room for them. Fetches also wait for the end of a
    /// rate limit.
    fn start_waiting(&mut self) {
        let context = || {
            (
                self.client.clone(),
                self.account.clone(),
                self.signals.clone(),
            )
        };
        let write = |mut command| {
            if let SyncCommand::Send { request } = &mut command {
                request.queue_id.clone_from(&self.queue_id);
                if self
                    .feature_level
                    .is_some_and(|level| level < IDEMPOTENCY_KEY_FEATURE_LEVEL)
                {
                    request.idempotency_key = None;
                }
            }
            let (client, account, signals) = context();
            run_write(client, account, signals, command)
        };
        self.writes.start(write);
        self.channel_writes.start(write);
        self.star_writes.start(write);
        if self.fetches_paused_until.is_some() {
            return;
        }
        let fetch = |command| {
            let (client, account, signals) = context();
            run_fetch(client, account, signals, command)
        };
        self.pages.start(fetch);
        self.media.start(fetch);
        self.topics.start(fetch);
    }

    /// Deals with a task that ended and starts the commands it left room for.
    fn on_ended(&mut self, ended: Ended) {
        if let Some(signal) = ended.unreported {
            let _ = self.emit(signal);
        }
        if let Some(RateLimit(retry_after)) = ended.rate_limit {
            let pause = fetch_pause(retry_after, &self.config);
            let until = Instant::now() + pause;
            tracing::debug!(
                pause_ms = pause.as_millis(),
                "rate limited; pausing fetches"
            );
            self.fetches_paused_until = self.fetches_paused_until.max(Some(until));
        }
        self.start_waiting();
    }

    /// Handles a command received while a request or backoff is pending. Fetches and
    /// writes run as their own tasks, at once or when an earlier one finishes. Returns `Stop`
    /// on shutdown or when every handle is gone.
    fn on_command(&mut self, command: Option<SyncCommand>) -> Flow {
        let Some(command) = command else {
            self.abort_tasks();
            return Flow::Stop;
        };
        let lane = match &command {
            SyncCommand::Shutdown => {
                self.abort_tasks();
                return Flow::Stop;
            }
            SyncCommand::ReportActivity => {
                self.presence.note_activity();
                return Flow::Continue;
            }
            SyncCommand::FetchHistory { .. }
            | SyncCommand::FetchFeed { .. }
            | SyncCommand::FetchRecentDms { .. }
            | SyncCommand::FetchAllOrgSearch { .. } => &mut self.pages,
            SyncCommand::FetchMedia { .. } | SyncCommand::FetchPublicMedia { .. } => {
                &mut self.media
            }
            SyncCommand::FetchChannelTopics { .. } => &mut self.topics,
            SyncCommand::MarkFlags { flag, .. } if flag == "starred" => &mut self.star_writes,
            SyncCommand::MarkFlagsForNarrow { request } if request.flag == "starred" => {
                &mut self.star_writes
            }
            SyncCommand::Send { .. }
            | SyncCommand::SendReply { .. }
            | SyncCommand::FindSent { .. }
            | SyncCommand::FetchRawMessage { .. }
            | SyncCommand::EditMessage { .. }
            | SyncCommand::DeleteMessage { .. }
            | SyncCommand::ToggleReaction { .. }
            | SyncCommand::UploadFile { .. }
            | SyncCommand::UploadAvatar { .. }
            | SyncCommand::ResetAvatar
            | SyncCommand::SetTyping { .. }
            | SyncCommand::MarkFlags { .. }
            | SyncCommand::MarkFlagsForNarrow { .. }
            | SyncCommand::PostSubmessage { .. }
            | SyncCommand::CreateReminder { .. } => &mut self.writes,
            SyncCommand::UpdateUserTopic { .. }
            | SyncCommand::SubscribeChannel { .. }
            | SyncCommand::UnsubscribeChannel { .. }
            | SyncCommand::SetChannelMuted { .. } => &mut self.channel_writes,
        };
        if lane.is_full() {
            tracing::warn!("too many pending requests; refusing a command");
            return match failure(&command, QUEUE_FULL) {
                Some(signal) => self.emit(signal),
                None => Flow::Continue,
            };
        }
        lane.waiting.push_back(command);
        self.start_waiting();
        Flow::Continue
    }

    /// Polls `fut` to completion while serving commands, without restarting it. Returns
    /// `None` if shutdown arrives first.
    async fn drive<F: Future>(&mut self, fut: F) -> Option<F::Output> {
        tokio::pin!(fut);
        loop {
            let paused_until = self.fetches_paused_until;
            let presence_due = self.presence.next_due();
            let ended = tokio::select! {
                out = &mut fut => return Some(out),
                cmd = self.commands.recv() => {
                    if let Flow::Stop = self.on_command(cmd) {
                        return None;
                    }
                    continue;
                }
                () = tokio::time::sleep_until(paused_until.unwrap_or_else(Instant::now)),
                    if paused_until.is_some() =>
                {
                    self.fetches_paused_until = None;
                    self.start_waiting();
                    continue;
                }
                () = tokio::time::sleep_until(presence_due.unwrap_or_else(Instant::now)),
                    if presence_due.is_some() =>
                {
                    self.presence.send(self.client.clone());
                    continue;
                }
                Some(joined) = self.presence.in_flight.join_next() => {
                    if let Some(response) = self.presence.finish(joined, &self.config) {
                        let _ = self.emit(SyncSignal::PresenceUpdated { response });
                    }
                    continue;
                }
                Some(ended) = self.pages.next_ended() => ended,
                Some(ended) = self.media.next_ended() => ended,
                Some(ended) = self.topics.next_ended() => ended,
                Some(ended) = self.writes.next_ended() => ended,
                Some(ended) = self.channel_writes.next_ended() => ended,
                Some(ended) = self.star_writes.next_ended() => ended,
            };
            self.on_ended(ended);
        }
    }

    /// Reports `Backoff` and sleeps for `delay`. Returns `Stop` if shutdown arrives meanwhile.
    async fn backoff(&mut self, attempt: u32, delay: Duration) -> Flow {
        let state = ConnectionState::Backoff {
            attempt,
            retry_in_ms: u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
        };
        self.presence.paused = true;
        if let Flow::Stop = self.emit(SyncSignal::ConnectionState(state)) {
            return Flow::Stop;
        }
        match self.drive(tokio::time::sleep(delay)).await {
            Some(()) => Flow::Continue,
            None => Flow::Stop,
        }
    }

    /// Reports a failed request and decides whether to retry. Before stopping for good, every
    /// unfinished command gets a failure signal.
    async fn fail(&mut self, err: ApiError, attempt: &mut u32) -> Flow {
        if let Flow::Stop = self.emit(SyncSignal::Error(safe_write_error(&err))) {
            return Flow::Stop;
        }
        self.unconfirmed_401s = match err {
            ApiError::ProxyUnauthorized => self.unconfirmed_401s.saturating_add(1),
            _ => 0,
        };
        if is_fatal(&err) || self.unconfirmed_401s >= MAX_UNCONFIRMED_401S {
            self.fail_unfinished().await;
            if matches!(err, ApiError::Unauthorized | ApiError::ProxyUnauthorized) {
                let _ = self.emit(SyncSignal::AuthFailed(safe_write_error(&err)));
            }
            let _ = self.emit(SyncSignal::ConnectionState(ConnectionState::Offline));
            return Flow::Stop;
        }
        *attempt = attempt.saturating_add(1);
        let unit = self.jitter.next_unit();
        let delay = match err {
            // Something in front of Zulip answered, such as a maintenance or sign-in page. That
            // lasts minutes, so start at the longest delay.
            ApiError::Redirect { .. } | ApiError::ProxyUnauthorized => {
                backoff_delay(u32::MAX, &self.config, unit)
            }
            ApiError::RateLimited { retry_after_secs } => {
                retry_delay(*attempt, retry_after_secs, &self.config, unit)
            }
            _ => backoff_delay(*attempt, &self.config, unit),
        };
        self.backoff(*attempt, delay).await
    }

    /// Reports `events` in id order and never twice, whatever order or repetition the server
    /// sent, and moves `last_event_id` past them. `feature_level` is the one the queue was
    /// registered at. Returns `None` when nobody receives signals any more.
    fn deliver(
        &self,
        mut events: Vec<ZulipEventEnvelope>,
        last_event_id: &mut i64,
        feature_level: u32,
    ) -> Option<Delivered> {
        events.sort_by_key(|e| e.id);
        let mut delivered = Delivered::default();
        for envelope in events {
            if envelope.id <= *last_event_id {
                continue;
            }
            *last_event_id = envelope.id;
            let restarted = match &envelope.event {
                ZulipEvent::Heartbeat => continue,
                ZulipEvent::Restart(restart) => {
                    delivered.upgraded |= !names_feature_level(restart, feature_level);
                    true
                }
                _ => false,
            };
            delivered.any = true;
            if let Flow::Stop = self.emit(SyncSignal::Event(envelope)) {
                return None;
            }
            // The queue survived the restart, so the Account is still connected. `zmodel` keeps
            // its state on this event; saying so again only tells receivers that watch
            // `ConnectionState` that the restart is over.
            if restarted
                && let Flow::Stop =
                    self.emit(SyncSignal::ConnectionState(ConnectionState::Connected))
            {
                return None;
            }
        }
        Some(delivered)
    }

    /// When to re-register after a `restart` event: a random time within
    /// `restart_reregister_delay`.
    fn restart_reregister_at(&mut self) -> Instant {
        let delay = self.config.restart_reregister_delay;
        Instant::now() + delay.mul_f64(self.jitter.next_unit())
    }

    /// Aborts fetches and writes and deletes the queue, giving the server a bounded time to
    /// answer.
    async fn stop_with_queue(&mut self, client: &ZulipClient, queue_id: &str) {
        self.abort_tasks();
        delete_queue(client, queue_id).await;
    }

    async fn run(mut self) {
        let client = self.client.clone();
        let request = self.register.clone();
        // Failures since the last registration or long-poll that worked. A `dont_block` poll or a
        // planned replacement that works does not end the count: it says nothing about whether
        // the next long-poll will.
        let mut attempt: u32 = 0;
        // Expiries in a row of queues that were not healthy (see the expiry arm below).
        let mut consecutive_queue_expiries: u32 = 0;
        // A queue registered to replace one that still works, after a server upgrade, and whether
        // the old one was read to its end.
        let mut replacement: Option<(RegisterResponse, bool)> = None;
        'register: loop {
            let (reg, planned_replacement) = match replacement.take() {
                Some(replacement) => replacement,
                None => {
                    if let Flow::Stop =
                        self.emit(SyncSignal::ConnectionState(ConnectionState::Connecting))
                    {
                        return;
                    }
                    let Some(result) = self.drive(client.register(&request)).await else {
                        return;
                    };
                    match result {
                        Ok(reg) => {
                            attempt = 0;
                            self.unconfirmed_401s = 0;
                            (reg, false)
                        }
                        Err(err) => match self.fail(err, &mut attempt).await {
                            Flow::Continue => continue 'register,
                            Flow::Stop => return,
                        },
                    }
                }
            };
            let queue_id = reg.queue_id.clone();
            let mut last_event_id = reg.last_event_id;
            let timeout = longpoll_timeout(
                reg.event_queue_longpoll_timeout_secs,
                self.config.longpoll_padding,
            );
            let feature_level = reg.zulip_feature_level;
            let registered_at = Instant::now();
            let mut queue_delivered = false;
            // Polls in a row that came back at once without a new event.
            let mut consecutive_no_progress: u32 = 0;
            // Set by a failed poll, which leaves the Account in `Backoff`, until one succeeds.
            let mut ask_now = false;
            // Set by a `restart` event with a new feature level: when to replace this queue.
            let mut reregister_at: Option<Instant> = None;
            self.queue_id = Some(queue_id.clone());
            self.feature_level = Some(feature_level);
            self.presence.begin(&reg, planned_replacement, &self.config);
            tracing::info!(feature_level, "event queue registered");
            let registered = SyncSignal::Registered {
                response: Box::new(reg),
                planned_replacement,
            };
            if let Flow::Stop = self.emit(registered) {
                return;
            }
            if let Flow::Stop = self.emit(SyncSignal::ConnectionState(ConnectionState::Connected)) {
                return;
            }
            loop {
                let poll_started = Instant::now();
                let reregister = reregister_at.is_some_and(|at| at <= poll_started);
                // After a failure, a poll that waits for the next event or heartbeat would keep
                // the Account in `Backoff` for up to a minute after the network is back. Before
                // replacing the queue, it only collects what is already there.
                let dont_block = ask_now || reregister;
                let poll = async {
                    if dont_block {
                        return Some(client.get_events_now(&queue_id, last_event_id).await);
                    }
                    let poll = client.get_events(&queue_id, last_event_id, timeout);
                    match reregister_at {
                        // Events of an abandoned poll stay queued until a later one acknowledges
                        // them.
                        Some(at) => tokio::time::timeout_at(at, poll).await.ok(),
                        None => Some(poll.await),
                    }
                };
                let Some(polled) = self.drive(poll).await else {
                    self.stop_with_queue(&client, &queue_id).await;
                    return;
                };
                let Some(result) = polled else {
                    continue;
                };
                match result {
                    Ok(batch) => {
                        if !dont_block {
                            attempt = 0;
                            self.unconfirmed_401s = 0;
                        }
                        if ask_now {
                            ask_now = false;
                            self.presence.resume();
                            if let Flow::Stop =
                                self.emit(SyncSignal::ConnectionState(ConnectionState::Connected))
                            {
                                return;
                            }
                        }
                        let Some(delivered) =
                            self.deliver(batch.events, &mut last_event_id, feature_level)
                        else {
                            return;
                        };
                        if delivered.upgraded && reregister_at.is_none() {
                            reregister_at = Some(self.restart_reregister_at());
                        }
                        queue_delivered |= delivered.any;
                        if reregister {
                            let Some(result) = self.drive(client.register(&request)).await else {
                                self.stop_with_queue(&client, &queue_id).await;
                                return;
                            };
                            match result {
                                Ok(reg) => {
                                    tracing::info!("replacing the event queue after an upgrade");
                                    let leftover =
                                        leftover_events(&client, &queue_id, last_event_id, &reg);
                                    let Some(leftover) = self.drive(leftover).await else {
                                        tokio::join!(
                                            self.stop_with_queue(&client, &queue_id),
                                            delete_queue(&client, &reg.queue_id),
                                        );
                                        return;
                                    };
                                    if self
                                        .deliver(leftover.events, &mut last_event_id, feature_level)
                                        .is_none()
                                    {
                                        return;
                                    }
                                    // As after an expiry, results of these fetches would land
                                    // after the new snapshot.
                                    self.abort_fetches();
                                    self.presence.interrupt();
                                    if let Flow::Stop = self.emit(SyncSignal::QueueExpired) {
                                        return;
                                    }
                                    delete_queue_in_background(client.clone(), queue_id);
                                    replacement = Some((reg, leftover.complete));
                                    continue 'register;
                                }
                                Err(err) if is_fatal(&err) => {
                                    let _ = self.fail(err, &mut attempt).await;
                                    self.stop_with_queue(&client, &queue_id).await;
                                    return;
                                }
                                Err(err) => {
                                    // The old queue still works, so keep it and try again later.
                                    tracing::debug!(
                                        error = %safe_write_error(&err),
                                        "could not replace the event queue after an upgrade"
                                    );
                                    let retry_at = self.restart_reregister_at();
                                    reregister_at = Some(retry_at + self.config.max_backoff);
                                    continue;
                                }
                            }
                        }
                        // An empty answer after a real wait is how an idle long-poll ends, and
                        // one that was asked not to wait says nothing about pacing.
                        if delivered.any
                            || dont_block
                            || poll_started.elapsed() >= self.config.min_backoff
                        {
                            consecutive_no_progress = 0;
                            continue;
                        }
                        consecutive_no_progress = consecutive_no_progress.saturating_add(1);
                        if consecutive_no_progress >= 2 {
                            // The server is answering, so this is only a pause: reporting
                            // `Backoff` would block sends and edits in the app.
                            let delay = backoff_delay(
                                consecutive_no_progress - 1,
                                &self.config,
                                self.jitter.next_unit(),
                            );
                            if self.drive(tokio::time::sleep(delay)).await.is_none() {
                                self.stop_with_queue(&client, &queue_id).await;
                                return;
                            }
                        }
                    }
                    Err(ApiError::BadEventQueueId { .. }) => {
                        tracing::info!("event queue expired; re-registering");
                        // Results of fetches started against the old queue's state would
                        // land after the new snapshot, so drop them. Writes keep running:
                        // aborting one would leave its caller waiting for a result.
                        self.abort_fetches();
                        self.presence.stop();
                        self.queue_id = None;
                        attempt = 0;
                        self.unconfirmed_401s = 0;
                        if let Flow::Stop = self.emit(SyncSignal::QueueExpired) {
                            return;
                        }
                        // A healthy queue delivered an event and lived for `min_backoff`, or
                        // lived for `max_backoff`. An event alone proves nothing: a server can
                        // make one up for every queue it is about to expire.
                        let lived = registered_at.elapsed();
                        if lived >= self.config.max_backoff
                            || (queue_delivered && lived >= self.config.min_backoff)
                        {
                            consecutive_queue_expiries = 0;
                        }
                        consecutive_queue_expiries = consecutive_queue_expiries.saturating_add(1);
                        // The first expiry recovers at once. A server that keeps expiring
                        // fresh queues must not make the loop re-register without a pause.
                        if consecutive_queue_expiries >= 2 {
                            let delay = backoff_delay(
                                consecutive_queue_expiries,
                                &self.config,
                                self.jitter.next_unit(),
                            );
                            if let Flow::Stop =
                                self.backoff(consecutive_queue_expiries, delay).await
                            {
                                return;
                            }
                        }
                        continue 'register;
                    }
                    Err(err) => {
                        ask_now = true;
                        if let Flow::Stop = self.fail(err, &mut attempt).await {
                            self.stop_with_queue(&client, &queue_id).await;
                            return;
                        }
                    }
                }
            }
        }
    }
}

/// Deletes a queue that has been replaced, without holding up the loop. A failure is harmless:
/// the server drops idle queues by itself.
fn delete_queue_in_background(client: ZulipClient, queue_id: String) {
    tokio::spawn(async move {
        delete_queue(&client, &queue_id).await;
    });
}

async fn delete_queue(client: &ZulipClient, queue_id: &str) {
    let _ = tokio::time::timeout(DELETE_QUEUE_TIMEOUT, client.delete_queue(queue_id)).await;
}

/// Whether a `restart` event says that the server runs at `level`. False when the event names no
/// level or one that is not a number.
fn names_feature_level(restart: &RawEvent, level: u32) -> bool {
    let named = restart.fields.get("zulip_feature_level");
    named.and_then(|v| v.as_u64()) == Some(u64::from(level))
}

/// What [`leftover_events`] read.
struct Leftover {
    events: Vec<ZulipEventEnvelope>,
    /// No read failed or timed out, so nothing the old queue held is missing or repeated.
    complete: bool,
}

/// Events after `last_event_id` still held by the queue that `new` is about to replace. A message
/// that arrived while `new` was being registered may be nowhere else: `new` can start after it.
///
/// Messages that `new` holds as well are left out, since `new` will deliver them. They have to
/// come from there, because its snapshot does not count them and replaces what an earlier event
/// said. A failed read ends the reading and is reported only as `complete: false`: the old queue
/// is about to be deleted, so there is no point in asking it again.
async fn leftover_events(
    client: &ZulipClient,
    queue_id: &str,
    last_event_id: i64,
    new: &RegisterResponse,
) -> Leftover {
    let read = async |queue_id: &str, last_event_id: i64| {
        let poll = client.get_events_now(queue_id, last_event_id);
        match tokio::time::timeout(LAST_READ_TIMEOUT, poll).await {
            Ok(Ok(batch)) => Some(batch.events),
            Ok(Err(err)) => {
                tracing::debug!(error = %safe_write_error(&err), "could not read a queue again");
                None
            }
            Err(_) => {
                tracing::debug!("reading a queue again timed out");
                None
            }
        }
    };
    let Some(mut events) = read(queue_id, last_event_id).await else {
        return Leftover {
            events: Vec::new(),
            complete: false,
        };
    };
    let mut complete = true;
    if events.iter().any(|e| new_message_id(e).is_some()) {
        // Asked second: an event is added to both queues at once, so whatever the old queue
        // returned is here too if `new` holds it.
        match read(&new.queue_id, new.last_event_id).await {
            Some(newer) => {
                let held: HashSet<u64> = newer.iter().filter_map(new_message_id).collect();
                events.retain(|e| new_message_id(e).is_none_or(|id| !held.contains(&id)));
            }
            None => complete = false,
        }
    }
    Leftover { events, complete }
}

/// The ID of the message a `message` event brings.
fn new_message_id(envelope: &ZulipEventEnvelope) -> Option<u64> {
    match &envelope.event {
        ZulipEvent::Message { message, .. } => Some(message.id),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_presence_interval_follows_the_server_within_bounds() {
        let secs = Duration::from_secs;
        for (server, configured, interval) in [
            (None, None, secs(60)),
            (Some(90), None, secs(90)),
            (Some(0), None, secs(15)),
            (Some(u64::MAX), None, secs(600)),
            (
                Some(90),
                Some(Duration::from_millis(5)),
                Duration::from_millis(5),
            ),
        ] {
            assert_eq!(presence_interval(server, configured), interval);
        }
    }

    #[test]
    fn a_user_is_active_for_three_minutes_after_the_last_input() {
        let mut presence = Presence::default();
        let now = Instant::now();
        assert!(!presence.take_active(now));
        presence.note_activity();
        let input = presence.last_activity.unwrap_or(now);
        let after = |secs| input + Duration::from_secs(secs);
        assert!(presence.take_active(after(179)));
        assert!(!presence.take_active(after(180)));
        assert!(!presence.take_active(after(600)));
    }

    #[test]
    fn activity_since_the_last_report_counts_for_one_interval() {
        // An interval below three minutes makes no difference.
        for (interval, limit) in [(60, 180), (600, 600)] {
            let mut presence = Presence {
                interval: Duration::from_secs(interval),
                ..Presence::default()
            };
            presence.note_activity();
            let input = presence.last_activity.unwrap_or_else(Instant::now);
            let after = |secs| input + Duration::from_secs(secs);
            assert!(presence.take_active(after(limit)), "{interval}");
            assert!(!presence.take_active(after(limit)), "{interval}: used up");
            // Input from early in a long outage says nothing about now.
            presence.activity_since_ping = true;
            assert!(!presence.take_active(after(limit + 1)), "{interval}");
            assert!(!presence.activity_since_ping);
        }
    }

    #[test]
    fn backoff_grows_and_caps() {
        let cfg = SyncConfig {
            min_backoff: Duration::from_secs(1),
            max_backoff: Duration::from_secs(30),
            longpoll_padding: Duration::from_secs(10),
            ..SyncConfig::default()
        };
        assert_eq!(backoff_delay(1, &cfg, 1.0), Duration::from_secs(1));
        assert_eq!(backoff_delay(3, &cfg, 1.0), Duration::from_secs(4));
        assert_eq!(backoff_delay(10, &cfg, 1.0), Duration::from_secs(30));
        assert_eq!(backoff_delay(u32::MAX, &cfg, 0.0), Duration::from_secs(15));
        assert_eq!(backoff_delay(0, &cfg, 0.0), Duration::from_millis(500));
    }

    #[test]
    fn retry_after_stays_within_the_backoff_bounds() {
        let cfg = SyncConfig {
            min_backoff: Duration::from_millis(250),
            max_backoff: Duration::from_secs(30),
            longpoll_padding: Duration::from_secs(10),
            ..SyncConfig::default()
        };
        assert_eq!(
            retry_delay(1, Some(0), &cfg, 0.0),
            Duration::from_millis(250)
        );
        assert_eq!(
            retry_delay(9, Some(0), &cfg, 1.0),
            Duration::from_millis(250)
        );
        assert_eq!(retry_delay(1, Some(3), &cfg, 0.0), Duration::from_secs(3));
        assert_eq!(
            retry_delay(1, Some(3600), &cfg, 0.0),
            Duration::from_secs(30)
        );
        assert_eq!(
            retry_delay(1, Some(u64::MAX), &cfg, 0.0),
            Duration::from_secs(30)
        );
        assert_eq!(retry_delay(3, None, &cfg, 1.0), Duration::from_secs(1));
    }

    #[test]
    fn fetch_pause_honors_retry_after_within_bounds() {
        let cfg = SyncConfig {
            min_backoff: Duration::from_millis(250),
            max_backoff: Duration::from_secs(1),
            ..SyncConfig::default()
        };
        for (retry_after, expected) in [
            (None, Duration::from_millis(250)),
            (Some(0), Duration::from_millis(250)),
            // `max_backoff` does not cut it short.
            (Some(45), Duration::from_secs(45)),
            (Some(u64::MAX), MAX_FETCH_PAUSE),
        ] {
            assert_eq!(fetch_pause(retry_after, &cfg), expected, "{retry_after:?}");
        }
    }

    #[test]
    fn media_errors_are_permanent_only_when_the_answer_will_not_change() {
        use MediaFetchErrorKind::{Permanent, Transient};
        let http = |status| ApiError::Http {
            status,
            code: None,
            message: String::new(),
        };
        for (err, kind) in [
            (http(400), Permanent),
            (http(403), Permanent),
            (http(404), Permanent),
            (http(408), Transient),
            (http(500), Transient),
            (http(504), Transient),
            (ApiError::InvalidUrl(String::new()), Permanent),
            (ApiError::BodyTooLarge { limit: 1 }, Permanent),
            (ApiError::Unauthorized, Permanent),
            (ApiError::ProxyUnauthorized, Transient),
            (ApiError::Transport(String::new()), Transient),
            (
                ApiError::RateLimited {
                    retry_after_secs: None,
                },
                Transient,
            ),
            (ApiError::Redirect { status: 301 }, Permanent),
            (ApiError::Redirect { status: 302 }, Transient),
            (ApiError::Redirect { status: 308 }, Permanent),
        ] {
            assert_eq!(MediaFetchErrorKind::of(&err), kind, "{err:?}");
        }
    }

    #[test]
    fn longpoll_timeout_is_clamped_and_never_overflows() {
        let padding = Duration::from_secs(10);
        for (server, expected) in [
            (0, 20),
            (10, 20),
            (90, 100),
            (300, 310),
            (301, 310),
            (86_400, 310),
            (u64::MAX, 310),
        ] {
            assert_eq!(
                longpoll_timeout(server, padding),
                Duration::from_secs(expected),
                "{server}"
            );
        }
        assert_eq!(longpoll_timeout(u64::MAX, Duration::MAX), Duration::MAX);
    }

    #[test]
    fn safe_write_error_keeps_status_and_code_only() {
        let http = ApiError::Http {
            status: 413,
            code: Some("FILE_TOO_LARGE".to_owned()),
            message: "secret-report.pdf is too large".to_owned(),
        };
        assert_eq!(safe_write_error(&http), "HTTP 413 (FILE_TOO_LARGE)");
        let http = ApiError::Http {
            status: 400,
            code: None,
            message: "Content: draft body".to_owned(),
        };
        assert_eq!(safe_write_error(&http), "HTTP 400");
        let transport = ApiError::Transport("error at /home/me/upload.png".to_owned());
        assert_eq!(safe_write_error(&transport), "network error");
        let url = ApiError::InvalidUrl("https://user:pw@chat.example.test/x".to_owned());
        assert_eq!(safe_write_error(&url), "invalid URL");
        let redirect = ApiError::Redirect { status: 302 };
        assert_eq!(safe_write_error(&redirect), "HTTP 302 redirect refused");
        let proxy = ApiError::ProxyUnauthorized;
        assert_eq!(safe_write_error(&proxy), "HTTP 401 from a proxy");
        let large = ApiError::BodyTooLarge { limit: 1024 };
        assert_eq!(safe_write_error(&large), "response too large");
        let queue = ApiError::BadEventQueueId {
            queue_id: "1517975029:0".to_owned(),
        };
        assert_eq!(safe_write_error(&queue), "event queue expired");
        let limited = ApiError::RateLimited {
            retry_after_secs: Some(3),
        };
        assert_eq!(safe_write_error(&limited), "rate limited (retry after 3 s)");
    }

    #[test]
    fn jitter_stays_in_unit_range() {
        let mut j = Jitter::seeded("acct");
        for _ in 0..1000 {
            let u = j.next_unit();
            assert!((0.0..1.0).contains(&u));
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn unreachable_server_backs_off_and_shuts_down() -> Result<(), Box<dyn std::error::Error>>
    {
        let client = ZulipClient::new(zapi::Credentials {
            realm_url: "http://127.0.0.1:9".parse()?,
            username: "u".to_owned(),
            api_key: zapi::SecretString::new("k"),
        })?;
        let (tx, mut rx) = mpsc::unbounded_channel();
        let config = SyncConfig {
            min_backoff: Duration::from_secs(30),
            ..SyncConfig::default()
        };
        let account = AccountId("a1".to_owned());
        let sup = AccountSupervisor::spawn(
            account.clone(),
            client,
            RegisterRequest::default(),
            config,
            tx,
        );
        let mut saw_backoff = false;
        while let Some((acct, signal)) = rx.recv().await {
            assert_eq!(acct, account);
            if let SyncSignal::ConnectionState(ConnectionState::Backoff { attempt: 1, .. }) = signal
            {
                saw_backoff = true;
                break;
            }
        }
        assert!(saw_backoff);
        tokio::time::timeout(Duration::from_secs(5), sup.shutdown()).await?;
        Ok(())
    }
}
