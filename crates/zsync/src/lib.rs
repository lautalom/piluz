//! Keeps one Zulip event queue alive per Account.
//!
//! An [`AccountSupervisor`] registers a queue, long-polls `GET /events`, reconnects with
//! jittered exponential backoff, and re-registers after `BAD_EVENT_QUEUE_ID`, reporting
//! everything as [`SyncSignal`]s. Events from one queue are emitted in ascending id order and
//! at most once, even when the server reorders or repeats them. It also runs the fetches and
//! writes requested with [`SyncCommand`]s. It holds no UI or SQL handles.
//!
//! The server is not trusted to pace the loop. The long-poll timeout it asks for is clamped,
//! queues that keep expiring and polls that keep returning at once without news are retried
//! after the same delays as errors, and only a fixed number of fetches and writes run at a
//! time.

use std::collections::VecDeque;
use std::fmt;
use std::future::Future;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tokio::sync::mpsc;
use tokio::task::{JoinHandle, JoinSet};
use zapi::{
    Anchor, ApiError, ChannelTopicDto, FlagOp, FlagsForNarrowRequest, GetMessagesQuery,
    GetMessagesResponse, ReactionRequest, RegisterRequest, RegisterResponse, SendMessageRequest,
    TypingRequest, UpdateMessageRequest, ZulipClient, ZulipEvent, ZulipEventEnvelope,
};
use zmodel::{
    AccountId, ActiveView, ChannelId, ConversationKey, DraftKey, MessageId, VisibilityPolicy,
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

/// Most fetch tasks and most write tasks running at once. Later commands wait their turn in
/// the order they were sent.
const MAX_INFLIGHT_FETCHES: usize = 32;
const MAX_INFLIGHT_WRITES: usize = 32;

/// Most commands waiting behind each limit. A command that does not fit fails at once with
/// [`QUEUE_FULL`] instead of growing memory.
const MAX_WAITING_FETCHES: usize = 1024;
const MAX_WAITING_WRITES: usize = 1024;

/// The error text of a command refused because too many are already waiting.
const QUEUE_FULL: &str = "too many pending requests";

/// Reconnect and long-poll timing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncConfig {
    pub min_backoff: Duration,
    pub max_backoff: Duration,
    /// Added to the server's `event_queue_longpoll_timeout_seconds`, kept within 10 to 300 s,
    /// for the HTTP timeout.
    pub longpoll_padding: Duration,
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self {
            min_backoff: Duration::from_secs(1),
            max_backoff: Duration::from_secs(60),
            longpoll_padding: Duration::from_secs(10),
        }
    }
}

/// Requests sent to a running supervisor.
///
/// Fetches and writes run as separate tasks next to the event long-poll, so a slow request
/// never delays events and a command never restarts the long-poll. Fetches are
/// `FetchHistory`, `FetchFeed`, `FetchChannelTopics`, `FetchMedia`, and `FetchPublicMedia`;
/// every other command except `Shutdown` is a write. A queue expiry aborts fetches but lets writes finish and
/// report. At most 32 fetches and 32 writes run at once; up to 1024 more of each wait, and
/// commands past that report an error right away.
///
/// `Debug` never prints message bodies, filenames, file bytes, media URLs (they can carry
/// signed tokens), search queries, emails in narrows, or submessage content. `FetchFeed`,
/// `MarkFlagsForNarrow`, and `UpdateUserTopic` also leave out narrow operands and Topic
/// names, printing lengths instead. Other commands print their `ConversationKey` or
/// `DraftKey`, which name the Topic, and `FetchHistory` prints its query.
#[derive(Clone, PartialEq)]
pub enum SyncCommand {
    FetchHistory {
        conversation: ConversationKey,
        query: GetMessagesQuery,
    },
    /// `GET /messages` for a feed view such as the Combined Feed, Starred, Mentions, or a
    /// search. Reports [`SyncSignal::FeedLoaded`] with the same `view`.
    FetchFeed {
        view: ActiveView,
        query: GetMessagesQuery,
    },
    /// Set `allow_empty_topic_name` only for servers at FL 334 or later.
    FetchChannelTopics {
        channel_id: ChannelId,
        allow_empty_topic_name: bool,
    },
    /// Downloads `/user_uploads/...` or `/user_avatars/...` with the Account's credentials.
    FetchMedia { url: String },
    /// Downloads an absolute media URL, such as a custom emoji on a CDN, without the Account's
    /// credentials. Reports [`SyncSignal::MediaFetched`].
    FetchPublicMedia { url: String },
    /// `POST /messages`. Reports [`SyncSignal::SendFinished`] with the same `key`.
    Send {
        key: DraftKey,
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
    /// `POST /user_topics`. Reports [`SyncSignal::UserTopicUpdated`].
    UpdateUserTopic {
        channel_id: ChannelId,
        topic: String,
        policy: VisibilityPolicy,
    },
    /// `POST /submessage` for a poll or todo widget; `content` is a JSON string. Reports
    /// [`SyncSignal::SubmessagePosted`].
    PostSubmessage {
        message_id: MessageId,
        msg_type: String,
        content: String,
    },
    /// Deletes the queue and stops the supervisor. In-flight fetches and writes are
    /// aborted.
    Shutdown,
}

impl fmt::Debug for SyncCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FetchHistory {
                conversation,
                query,
            } => f
                .debug_struct("FetchHistory")
                .field("conversation", conversation)
                .field("query", query)
                .finish(),
            Self::FetchFeed { view, query } => f
                .debug_struct("FetchFeed")
                .field("view", view)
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
            Self::FetchMedia { url } => f
                .debug_struct("FetchMedia")
                .field("url_len", &url.len())
                .finish_non_exhaustive(),
            Self::FetchPublicMedia { .. } => {
                f.debug_struct("FetchPublicMedia").finish_non_exhaustive()
            }
            Self::Send { key, request } => f
                .debug_struct("Send")
                .field("key", key)
                .field("request", request)
                .finish(),
            Self::FetchRawMessage { message_id } => f
                .debug_struct("FetchRawMessage")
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
            Self::UploadFile {
                key,
                filename,
                bytes,
            } => f
                .debug_struct("UploadFile")
                .field("key", key)
                .field("filename_len", &filename.len())
                .field("bytes_len", &bytes.len())
                .finish(),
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
            Self::MarkFlagsForNarrow { request } => f
                .debug_struct("MarkFlagsForNarrow")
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
            } => f
                .debug_struct("UpdateUserTopic")
                .field("channel_id", channel_id)
                .field("topic_len", &topic.len())
                .field("policy", policy)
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
            Self::Shutdown => f.write_str("Shutdown"),
        }
    }
}

/// Reports from a supervisor, tagged with the Account on the shared channel.
///
/// `Debug` prints sizes and IDs only: no media or upload URLs, no bytes, no filenames, no
/// message content, and no search queries. The `Err` text of write results comes from
/// [`safe_write_error`].
#[derive(Clone, PartialEq)]
// `Event` (about 360 bytes) is the largest variant and also the most frequent one, so
// boxing it would cost an allocation per event to shrink the rare signals.
#[allow(clippy::large_enum_variant)]
pub enum SyncSignal {
    /// Boxed: a `RegisterResponse` is far larger than any other variant and arrives once per
    /// queue.
    Registered(Box<RegisterResponse>),
    Event(ZulipEventEnvelope),
    HistoryLoaded {
        conversation: ConversationKey,
        response: GetMessagesResponse,
    },
    /// The result of [`SyncCommand::FetchFeed`] for `view`.
    FeedLoaded {
        view: ActiveView,
        response: GetMessagesResponse,
    },
    TopicsLoaded {
        channel_id: ChannelId,
        topics: Vec<ChannelTopicDto>,
    },
    /// The result of [`SyncCommand::FetchMedia`] or [`SyncCommand::FetchPublicMedia`]. The
    /// error text comes from [`safe_write_error`], so it never holds the URL or the response body.
    MediaFetched {
        url: String,
        result: Result<Vec<u8>, String>,
    },
    /// The result of [`SyncCommand::Send`]: the new message's ID.
    SendFinished {
        key: DraftKey,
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
    /// The result of [`SyncCommand::MarkFlags`] or [`SyncCommand::MarkFlagsForNarrow`].
    FlagsUpdated {
        result: Result<(), String>,
    },
    /// The result of [`SyncCommand::UpdateUserTopic`].
    UserTopicUpdated {
        result: Result<(), String>,
    },
    /// The result of [`SyncCommand::PostSubmessage`].
    SubmessagePosted {
        message_id: MessageId,
        result: Result<(), String>,
    },
    /// The queue was garbage-collected; a new `Registered` follows once re-registration
    /// succeeds, and state derived from the old queue must be replaced. Fetches still in
    /// flight or waiting to start are dropped and report nothing, so callers re-issue the ones
    /// they need. Writes keep running and still report their result.
    QueueExpired,
    /// A failure description from [`safe_write_error`], without any server text.
    Error(String),
    ConnectionState(ConnectionState),
}

impl fmt::Debug for SyncSignal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Registered(reg) => f
                .debug_struct("Registered")
                .field("zulip_feature_level", &reg.zulip_feature_level)
                .field("last_event_id", &reg.last_event_id)
                .finish_non_exhaustive(),
            Self::Event(envelope) => f.debug_tuple("Event").field(envelope).finish(),
            Self::HistoryLoaded {
                conversation,
                response,
            } => f
                .debug_struct("HistoryLoaded")
                .field("conversation", conversation)
                .field("messages", &response.messages.len())
                .field("found_oldest", &response.found_oldest)
                .field("found_newest", &response.found_newest)
                .finish(),
            Self::FeedLoaded { view, response } => f
                .debug_struct("FeedLoaded")
                .field("view", view)
                .field("messages", &response.messages.len())
                .field("found_oldest", &response.found_oldest)
                .field("found_newest", &response.found_newest)
                .finish(),
            Self::TopicsLoaded { channel_id, topics } => f
                .debug_struct("TopicsLoaded")
                .field("channel_id", channel_id)
                .field("topics", &topics.len())
                .finish(),
            Self::MediaFetched { url, result } => {
                let result: Result<usize, &str> = match result {
                    Ok(bytes) => Ok(bytes.len()),
                    Err(err) => Err(err.as_str()),
                };
                f.debug_struct("MediaFetched")
                    .field("url_len", &url.len())
                    .field("result_bytes", &result)
                    .finish()
            }
            Self::SendFinished { key, result } => f
                .debug_struct("SendFinished")
                .field("key", key)
                .field("result", result)
                .finish(),
            Self::RawMessageLoaded { message_id, result } => {
                let result: Result<usize, &str> = match result {
                    Ok(raw) => Ok(raw.len()),
                    Err(err) => Err(err.as_str()),
                };
                f.debug_struct("RawMessageLoaded")
                    .field("message_id", message_id)
                    .field("raw_content_len", &result)
                    .finish()
            }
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
            Self::FileUploaded {
                key,
                filename,
                result,
            } => {
                let result: Result<usize, &str> = match result {
                    Ok(url) => Ok(url.len()),
                    Err(err) => Err(err.as_str()),
                };
                f.debug_struct("FileUploaded")
                    .field("key", key)
                    .field("filename_len", &filename.len())
                    .field("url_len", &result)
                    .finish()
            }
            Self::FlagsUpdated { result } => f
                .debug_struct("FlagsUpdated")
                .field("result", result)
                .finish(),
            Self::UserTopicUpdated { result } => f
                .debug_struct("UserTopicUpdated")
                .field("result", result)
                .finish(),
            Self::SubmessagePosted { message_id, result } => f
                .debug_struct("SubmessagePosted")
                .field("message_id", message_id)
                .field("result", result)
                .finish(),
            Self::QueueExpired => f.write_str("QueueExpired"),
            Self::Error(err) => f.debug_tuple("Error").field(err).finish(),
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

/// The HTTP timeout for `GET /events`: the server's long-poll timeout, clamped so a hostile
/// value can neither overflow nor hang the loop, plus `padding`.
fn longpoll_timeout(server_secs: u64, padding: Duration) -> Duration {
    let secs = server_secs.clamp(MIN_LONGPOLL_TIMEOUT_SECS, MAX_LONGPOLL_TIMEOUT_SECS);
    Duration::from_secs(secs).saturating_add(padding)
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
    account: AccountId,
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
                account: account.clone(),
                client,
                register,
                config,
                commands: rx,
                signals,
                fetches: JoinSet::new(),
                waiting_fetches: VecDeque::new(),
                writes: JoinSet::new(),
                waiting_writes: VecDeque::new(),
            }
            .run(),
        );
        Self {
            account,
            commands: tx,
            task,
        }
    }

    pub fn account(&self) -> &AccountId {
        &self.account
    }

    pub fn send(&self, command: SyncCommand) -> Result<(), SyncError> {
        self.commands.send(command).map_err(|_| SyncError::Stopped)
    }

    pub fn is_finished(&self) -> bool {
        self.task.is_finished()
    }

    /// Asks the loop to abort its fetches and writes, delete its queue, and stop, then waits
    /// for it.
    pub async fn shutdown(self) {
        let _ = self.commands.send(SyncCommand::Shutdown);
        let _ = self.task.await;
    }
}

/// Errors that retrying cannot fix.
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

struct Loop {
    account: AccountId,
    client: ZulipClient,
    register: RegisterRequest,
    config: SyncConfig,
    commands: mpsc::UnboundedReceiver<SyncCommand>,
    signals: SignalSender,
    jitter: Jitter,
    /// Fetch tasks started by commands. A queue expiry aborts them, since their results
    /// would land after the new snapshot. Dropping the set (when the loop returns) aborts
    /// them too. Holds at most [`MAX_INFLIGHT_FETCHES`].
    fetches: JoinSet<()>,
    /// Fetches to start once `fetches` has room, oldest first. A queue expiry clears it.
    waiting_fetches: VecDeque<SyncCommand>,
    /// Write tasks started by commands. A queue expiry leaves them running so each still
    /// reports its result; shutdown aborts them. Holds at most [`MAX_INFLIGHT_WRITES`].
    writes: JoinSet<()>,
    /// Writes to start once `writes` has room, oldest first. Kept across a queue expiry.
    waiting_writes: VecDeque<SyncCommand>,
}

/// The failure to report for a command refused because too many are already waiting, or
/// `None` for the ones that report nothing.
fn refused(command: SyncCommand) -> Option<SyncSignal> {
    let err = || QUEUE_FULL.to_owned();
    Some(match command {
        SyncCommand::FetchHistory { .. }
        | SyncCommand::FetchFeed { .. }
        | SyncCommand::FetchChannelTopics { .. } => SyncSignal::Error(err()),
        SyncCommand::FetchMedia { url } | SyncCommand::FetchPublicMedia { url } => {
            SyncSignal::MediaFetched {
                url,
                result: Err(err()),
            }
        }
        SyncCommand::Send { key, .. } => SyncSignal::SendFinished {
            key,
            result: Err(err()),
        },
        SyncCommand::FetchRawMessage { message_id } => SyncSignal::RawMessageLoaded {
            message_id,
            result: Err(err()),
        },
        SyncCommand::EditMessage { message_id, .. } => SyncSignal::EditMessageFinished {
            message_id,
            result: Err(err()),
        },
        SyncCommand::DeleteMessage { message_id } => SyncSignal::DeleteMessageFinished {
            message_id,
            result: Err(err()),
        },
        SyncCommand::ToggleReaction { message_id, .. } => SyncSignal::ReactionFinished {
            message_id,
            result: Err(err()),
        },
        SyncCommand::UploadFile { key, filename, .. } => SyncSignal::FileUploaded {
            key,
            filename,
            result: Err(err()),
        },
        SyncCommand::MarkFlags { .. } | SyncCommand::MarkFlagsForNarrow { .. } => {
            SyncSignal::FlagsUpdated { result: Err(err()) }
        }
        SyncCommand::UpdateUserTopic { .. } => SyncSignal::UserTopicUpdated { result: Err(err()) },
        SyncCommand::PostSubmessage { message_id, .. } => SyncSignal::SubmessagePosted {
            message_id,
            result: Err(err()),
        },
        SyncCommand::SetTyping { .. } | SyncCommand::Shutdown => return None,
    })
}

/// Runs one fetch and reports it. The server's error text can quote a search query or a Topic
/// name, so failures go through [`safe_write_error`]. A closed signal channel just drops the
/// result.
async fn run_fetch(
    client: ZulipClient,
    account: AccountId,
    signals: SignalSender,
    command: SyncCommand,
) {
    let signal = match command {
        SyncCommand::FetchHistory {
            conversation,
            query,
        } => match client.get_messages(&query).await {
            Ok(response) => SyncSignal::HistoryLoaded {
                conversation,
                response,
            },
            Err(err) => SyncSignal::Error(safe_write_error(&err)),
        },
        SyncCommand::FetchFeed { view, query } => match client.get_messages(&query).await {
            Ok(response) => SyncSignal::FeedLoaded { view, response },
            Err(err) => SyncSignal::Error(safe_write_error(&err)),
        },
        SyncCommand::FetchChannelTopics {
            channel_id,
            allow_empty_topic_name,
        } => match client
            .get_channel_topics(channel_id.0, allow_empty_topic_name)
            .await
        {
            Ok(resp) => SyncSignal::TopicsLoaded {
                channel_id,
                topics: resp.topics,
            },
            Err(err) => SyncSignal::Error(safe_write_error(&err)),
        },
        SyncCommand::FetchMedia { url } => {
            let result = client
                .fetch_authorized_bytes(&url)
                .await
                .map_err(|err| safe_write_error(&err));
            SyncSignal::MediaFetched { url, result }
        }
        SyncCommand::FetchPublicMedia { url } => {
            let result = client
                .fetch_public_media_bytes(&url)
                .await
                .map_err(|err| safe_write_error(&err));
            SyncSignal::MediaFetched { url, result }
        }
        _ => return,
    };
    let _ = signals.send((account, signal));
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
        ApiError::Http {
            status,
            code: Some(code),
            ..
        } => format!("HTTP {status} ({code})"),
        ApiError::Http {
            status, code: None, ..
        } => format!("HTTP {status}"),
        ApiError::Transport(_) => "network error".to_owned(),
        ApiError::InvalidUrl(_) => "invalid URL".to_owned(),
    }
}

/// Runs one write and reports it. Every error text goes through [`safe_write_error`].
/// `SetTyping` reports nothing and only logs a failure. A
/// closed signal channel just drops the result.
async fn run_write(
    client: ZulipClient,
    account: AccountId,
    signals: SignalSender,
    command: SyncCommand,
) {
    let signal = match command {
        SyncCommand::Send { key, request } => {
            let result = client
                .send_message(&request)
                .await
                .map(|resp| MessageId(resp.id))
                .map_err(|err| safe_write_error(&err));
            SyncSignal::SendFinished { key, result }
        }
        SyncCommand::FetchRawMessage { message_id } => {
            let result = client
                .get_raw_message(message_id.0)
                .await
                .map(|resp| resp.raw_content)
                .map_err(|err| safe_write_error(&err));
            SyncSignal::RawMessageLoaded { message_id, result }
        }
        SyncCommand::EditMessage {
            message_id,
            request,
        } => {
            let result = client
                .update_message(message_id.0, &request)
                .await
                .map_err(|err| safe_write_error(&err));
            SyncSignal::EditMessageFinished { message_id, result }
        }
        SyncCommand::DeleteMessage { message_id } => {
            let result = client
                .delete_message(message_id.0)
                .await
                .map_err(|err| safe_write_error(&err));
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
            };
            let result = result.map_err(|err| safe_write_error(&err));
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
                .map_err(|err| safe_write_error(&err));
            SyncSignal::FileUploaded {
                key,
                filename,
                result,
            }
        }
        SyncCommand::SetTyping { request } => {
            if let Err(err) = client.set_typing(&request).await {
                tracing::debug!(error = %safe_write_error(&err), "typing notification failed");
            }
            return;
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
                .map_err(|err| safe_write_error(&err));
            SyncSignal::FlagsUpdated { result }
        }
        SyncCommand::MarkFlagsForNarrow { request } => {
            let result = mark_flags_for_narrow(&client, request)
                .await
                .map_err(|err| safe_write_error(&err));
            SyncSignal::FlagsUpdated { result }
        }
        SyncCommand::UpdateUserTopic {
            channel_id,
            topic,
            policy,
        } => {
            let result = client
                .update_user_topic(channel_id.0, &topic, policy.as_api())
                .await
                .map_err(|err| safe_write_error(&err));
            SyncSignal::UserTopicUpdated { result }
        }
        SyncCommand::PostSubmessage {
            message_id,
            msg_type,
            content,
        } => {
            let result = client
                .post_submessage(message_id.0, &msg_type, &content)
                .await
                .map_err(|err| safe_write_error(&err));
            SyncSignal::SubmessagePosted { message_id, result }
        }
        _ => return,
    };
    let _ = signals.send((account, signal));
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
        self.fetches.abort_all();
        self.waiting_fetches.clear();
    }

    /// Aborts every fetch and write task and forgets the waiting ones.
    fn abort_tasks(&mut self) {
        self.abort_fetches();
        self.writes.abort_all();
        self.waiting_writes.clear();
    }

    /// Starts waiting fetches and writes while there is room for them.
    fn start_waiting(&mut self) {
        while self.fetches.len() < MAX_INFLIGHT_FETCHES
            && let Some(command) = self.waiting_fetches.pop_front()
        {
            self.fetches.spawn(run_fetch(
                self.client.clone(),
                self.account.clone(),
                self.signals.clone(),
                command,
            ));
        }
        while self.writes.len() < MAX_INFLIGHT_WRITES
            && let Some(command) = self.waiting_writes.pop_front()
        {
            self.writes.spawn(run_write(
                self.client.clone(),
                self.account.clone(),
                self.signals.clone(),
                command,
            ));
        }
    }

    /// Reports a command that found its wait queue full.
    fn refuse(&self, command: SyncCommand) -> Flow {
        tracing::warn!("too many pending requests; refusing a command");
        match refused(command) {
            Some(signal) => self.emit(signal),
            None => Flow::Continue,
        }
    }

    /// Handles a command received while a request or backoff is pending. Fetches and
    /// writes run as their own tasks, at once or when an earlier one finishes. Returns `Stop`
    /// on shutdown or when every handle is gone.
    fn on_command(&mut self, command: Option<SyncCommand>) -> Flow {
        match command {
            None | Some(SyncCommand::Shutdown) => {
                self.abort_tasks();
                Flow::Stop
            }
            Some(
                command @ (SyncCommand::FetchHistory { .. }
                | SyncCommand::FetchFeed { .. }
                | SyncCommand::FetchChannelTopics { .. }
                | SyncCommand::FetchMedia { .. }
                | SyncCommand::FetchPublicMedia { .. }),
            ) => {
                if self.waiting_fetches.len() >= MAX_WAITING_FETCHES {
                    return self.refuse(command);
                }
                self.waiting_fetches.push_back(command);
                self.start_waiting();
                Flow::Continue
            }
            Some(
                command @ (SyncCommand::Send { .. }
                | SyncCommand::FetchRawMessage { .. }
                | SyncCommand::EditMessage { .. }
                | SyncCommand::DeleteMessage { .. }
                | SyncCommand::ToggleReaction { .. }
                | SyncCommand::UploadFile { .. }
                | SyncCommand::SetTyping { .. }
                | SyncCommand::MarkFlags { .. }
                | SyncCommand::MarkFlagsForNarrow { .. }
                | SyncCommand::UpdateUserTopic { .. }
                | SyncCommand::PostSubmessage { .. }),
            ) => {
                if self.waiting_writes.len() >= MAX_WAITING_WRITES {
                    return self.refuse(command);
                }
                self.waiting_writes.push_back(command);
                self.start_waiting();
                Flow::Continue
            }
        }
    }

    /// Polls `fut` to completion while serving commands, without restarting it. Returns
    /// `None` if shutdown arrives first.
    async fn drive<F: Future>(&mut self, fut: F) -> Option<F::Output> {
        tokio::pin!(fut);
        loop {
            tokio::select! {
                out = &mut fut => return Some(out),
                cmd = self.commands.recv() => {
                    if let Flow::Stop = self.on_command(cmd) {
                        return None;
                    }
                }
                // A finished or aborted task leaves room for a waiting one.
                Some(_) = self.fetches.join_next(), if !self.fetches.is_empty() => {
                    self.start_waiting();
                }
                Some(_) = self.writes.join_next(), if !self.writes.is_empty() => {
                    self.start_waiting();
                }
            }
        }
    }

    /// Sleeps for the next backoff delay. Returns `Stop` if shutdown arrives meanwhile.
    async fn backoff(&mut self, attempt: u32, retry_after: Option<u64>) -> Flow {
        let delay = retry_delay(attempt, retry_after, &self.config, self.jitter.next_unit());
        let state = ConnectionState::Backoff {
            attempt,
            retry_in_ms: u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
        };
        if let Flow::Stop = self.emit(SyncSignal::ConnectionState(state)) {
            return Flow::Stop;
        }
        match self.drive(tokio::time::sleep(delay)).await {
            Some(()) => Flow::Continue,
            None => Flow::Stop,
        }
    }

    /// Reports a failed request and decides whether to retry.
    async fn fail(&mut self, err: ApiError, attempt: &mut u32) -> Flow {
        if let Flow::Stop = self.emit(SyncSignal::Error(safe_write_error(&err))) {
            return Flow::Stop;
        }
        if is_fatal(&err) {
            let _ = self.emit(SyncSignal::ConnectionState(ConnectionState::Offline));
            return Flow::Stop;
        }
        *attempt = attempt.saturating_add(1);
        let retry_after = match err {
            ApiError::RateLimited { retry_after_secs } => retry_after_secs,
            _ => None,
        };
        self.backoff(*attempt, retry_after).await
    }

    /// Aborts fetches and writes and deletes the queue, giving the server a bounded time to
    /// answer.
    async fn stop_with_queue(&mut self, client: &ZulipClient, queue_id: &str) {
        self.abort_tasks();
        let _ = tokio::time::timeout(DELETE_QUEUE_TIMEOUT, client.delete_queue(queue_id)).await;
    }

    async fn run(mut self) {
        let mut attempt: u32 = 0;
        // Expiries in a row of queues that were not healthy (see the expiry arm below).
        let mut consecutive_queue_expiries: u32 = 0;
        'register: loop {
            if let Flow::Stop = self.emit(SyncSignal::ConnectionState(ConnectionState::Connecting))
            {
                return;
            }
            let client = self.client.clone();
            let request = self.register.clone();
            let Some(result) = self.drive(client.register(&request)).await else {
                return;
            };
            let reg = match result {
                Ok(reg) => reg,
                Err(err) => match self.fail(err, &mut attempt).await {
                    Flow::Continue => continue 'register,
                    Flow::Stop => return,
                },
            };
            attempt = 0;
            let queue_id = reg.queue_id.clone();
            let mut last_event_id = reg.last_event_id;
            let timeout = longpoll_timeout(
                reg.event_queue_longpoll_timeout_secs,
                self.config.longpoll_padding,
            );
            let registered_at = Instant::now();
            let mut queue_delivered = false;
            // Polls in a row that came back at once without a new event.
            let mut consecutive_no_progress: u32 = 0;
            tracing::info!(
                feature_level = reg.zulip_feature_level,
                "event queue registered"
            );
            if let Flow::Stop = self.emit(SyncSignal::Registered(Box::new(reg))) {
                return;
            }
            if let Flow::Stop = self.emit(SyncSignal::ConnectionState(ConnectionState::Connected)) {
                return;
            }
            loop {
                let poll_started = Instant::now();
                let poll = client.get_events(&queue_id, last_event_id, timeout);
                let Some(result) = self.drive(poll).await else {
                    self.stop_with_queue(&client, &queue_id).await;
                    return;
                };
                match result {
                    Ok(batch) => {
                        if attempt > 0 {
                            attempt = 0;
                            if let Flow::Stop =
                                self.emit(SyncSignal::ConnectionState(ConnectionState::Connected))
                            {
                                return;
                            }
                        }
                        // Deliver in id order and never twice, whatever order or
                        // repetition the server sent.
                        let mut events = batch.events;
                        events.sort_by_key(|e| e.id);
                        let mut progressed = false;
                        for envelope in events {
                            if envelope.id <= last_event_id {
                                continue;
                            }
                            last_event_id = envelope.id;
                            if envelope.event == ZulipEvent::Heartbeat {
                                continue;
                            }
                            progressed = true;
                            if let Flow::Stop = self.emit(SyncSignal::Event(envelope)) {
                                return;
                            }
                        }
                        queue_delivered |= progressed;
                        // An empty answer after a real wait is how an idle long-poll ends.
                        if progressed || poll_started.elapsed() >= self.config.min_backoff {
                            consecutive_no_progress = 0;
                            continue;
                        }
                        consecutive_no_progress = consecutive_no_progress.saturating_add(1);
                        if consecutive_no_progress >= 2 {
                            // The server is answering, so this is only a pause: reporting
                            // `Backoff` would block sends and edits in the app.
                            let delay = retry_delay(
                                consecutive_no_progress - 1,
                                None,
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
                        attempt = 0;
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
                        if consecutive_queue_expiries >= 2
                            && let Flow::Stop = self.backoff(consecutive_queue_expiries, None).await
                        {
                            return;
                        }
                        continue 'register;
                    }
                    Err(err) => {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_and_caps() {
        let cfg = SyncConfig {
            min_backoff: Duration::from_secs(1),
            max_backoff: Duration::from_secs(30),
            longpoll_padding: Duration::from_secs(10),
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
