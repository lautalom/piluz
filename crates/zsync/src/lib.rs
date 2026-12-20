//! Keeps one Zulip event queue alive per Account.
//!
//! An [`AccountSupervisor`] registers a queue, long-polls `GET /events`, reconnects with
//! jittered exponential backoff, and re-registers after `BAD_EVENT_QUEUE_ID`, reporting
//! everything as [`SyncSignal`]s. Events from one queue are emitted in ascending id order and
//! at most once, even when the server reorders or repeats them. It holds no UI or SQL handles.

use std::fmt;
use std::future::Future;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::mpsc;
use tokio::task::{JoinHandle, JoinSet};
use zapi::{
    ApiError, ChannelTopicDto, GetMessagesQuery, GetMessagesResponse, RegisterRequest,
    RegisterResponse, SendMessageRequest, ZulipClient, ZulipEvent, ZulipEventEnvelope,
};
use zmodel::{AccountId, ChannelId, ConversationKey};

pub use zmodel::ConnectionState;

/// How long shutdown waits for `DELETE /events` before giving up on it.
const DELETE_QUEUE_TIMEOUT: Duration = Duration::from_secs(5);

/// Reconnect and long-poll timing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncConfig {
    pub min_backoff: Duration,
    pub max_backoff: Duration,
    /// Added to the server's `event_queue_longpoll_timeout_seconds` for the HTTP timeout.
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
/// Fetches run as separate tasks next to the event long-poll, so a slow fetch never delays
/// events and a command never restarts the long-poll. `Debug` omits media URLs, which can
/// carry signed tokens.
#[derive(Clone, PartialEq)]
pub enum SyncCommand {
    FetchHistory {
        conversation: ConversationKey,
        query: GetMessagesQuery,
    },
    /// Set `allow_empty_topic_name` only for servers at FL 334 or later.
    FetchChannelTopics {
        channel_id: ChannelId,
        allow_empty_topic_name: bool,
    },
    /// Downloads `/user_uploads/...` or `/user_avatars/...` with the Account's credentials.
    FetchMedia {
        url: String,
    },
    Send(SendMessageRequest),
    /// Deletes the queue and stops the supervisor. In-flight fetches are aborted.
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
            Self::Send(req) => f.debug_tuple("Send").field(req).finish(),
            Self::Shutdown => f.write_str("Shutdown"),
        }
    }
}

/// Reports from a supervisor, tagged with the Account on the shared channel.
///
/// `Debug` prints sizes and IDs only: no media URLs or bytes, and no message content.
#[derive(Clone, PartialEq)]
pub enum SyncSignal {
    Registered(RegisterResponse),
    Event(ZulipEventEnvelope),
    HistoryLoaded {
        conversation: ConversationKey,
        response: GetMessagesResponse,
    },
    TopicsLoaded {
        channel_id: ChannelId,
        topics: Vec<ChannelTopicDto>,
    },
    /// The result of [`SyncCommand::FetchMedia`]. The error text never holds the URL or the
    /// response body.
    MediaFetched {
        url: String,
        result: Result<Vec<u8>, String>,
    },
    /// The queue was garbage-collected; a new `Registered` follows once re-registration
    /// succeeds, and state derived from the old queue must be replaced. Fetches still in
    /// flight are aborted and report nothing, so callers re-issue the ones they need.
    QueueExpired,
    /// A failure description without secrets, emails, URLs, or message bodies.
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

    /// Asks the loop to abort its fetches, delete its queue, and stop, then waits for it.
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
    /// Fetch tasks started by commands. Dropping the set (when the loop returns) aborts them.
    fetches: JoinSet<()>,
}

/// Runs one fetch and reports it. A closed signal channel just drops the result.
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
            Err(err) => SyncSignal::Error(err.to_string()),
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
            Err(err) => SyncSignal::Error(err.to_string()),
        },
        SyncCommand::FetchMedia { url } => {
            let result = client
                .fetch_authorized_bytes(&url)
                .await
                .map_err(|err| err.to_string());
            SyncSignal::MediaFetched { url, result }
        }
        SyncCommand::Send(_) | SyncCommand::Shutdown => return,
    };
    let _ = signals.send((account, signal));
}

impl Loop {
    fn emit(&self, signal: SyncSignal) -> Flow {
        match self.signals.send((self.account.clone(), signal)) {
            Ok(()) => Flow::Continue,
            Err(_) => Flow::Stop,
        }
    }

    /// Handles a command received while a request or backoff is pending. Fetches start as
    /// their own tasks. Returns `Stop` on shutdown or when every handle is gone.
    fn on_command(&mut self, command: Option<SyncCommand>) -> Flow {
        match command {
            None | Some(SyncCommand::Shutdown) => {
                self.fetches.abort_all();
                Flow::Stop
            }
            Some(SyncCommand::Send(_)) => {
                tracing::debug!("send requested; sending lands in M3");
                Flow::Continue
            }
            Some(
                command @ (SyncCommand::FetchHistory { .. }
                | SyncCommand::FetchChannelTopics { .. }
                | SyncCommand::FetchMedia { .. }),
            ) => {
                self.fetches.spawn(run_fetch(
                    self.client.clone(),
                    self.account.clone(),
                    self.signals.clone(),
                    command,
                ));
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
                // Reap finished fetches so the set does not grow without bound.
                Some(_) = self.fetches.join_next(), if !self.fetches.is_empty() => {}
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
        if let Flow::Stop = self.emit(SyncSignal::Error(err.to_string())) {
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

    /// Aborts fetches and deletes the queue, giving the server a bounded time to answer.
    async fn stop_with_queue(&mut self, client: &ZulipClient, queue_id: &str) {
        self.fetches.abort_all();
        let _ = tokio::time::timeout(DELETE_QUEUE_TIMEOUT, client.delete_queue(queue_id)).await;
    }

    async fn run(mut self) {
        let mut attempt: u32 = 0;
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
            let timeout = Duration::from_secs(reg.event_queue_longpoll_timeout_secs)
                + self.config.longpoll_padding;
            tracing::info!(
                feature_level = reg.zulip_feature_level,
                "event queue registered"
            );
            if let Flow::Stop = self.emit(SyncSignal::Registered(reg)) {
                return;
            }
            if let Flow::Stop = self.emit(SyncSignal::ConnectionState(ConnectionState::Connected)) {
                return;
            }
            loop {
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
                        for envelope in events {
                            if envelope.id <= last_event_id {
                                continue;
                            }
                            last_event_id = envelope.id;
                            if envelope.event == ZulipEvent::Heartbeat {
                                continue;
                            }
                            if let Flow::Stop = self.emit(SyncSignal::Event(envelope)) {
                                return;
                            }
                        }
                    }
                    Err(ApiError::BadEventQueueId { .. }) => {
                        tracing::info!("event queue expired; re-registering");
                        // Results of fetches started against the old queue's state would
                        // land after the new snapshot, so drop them.
                        self.fetches.abort_all();
                        attempt = 0;
                        if let Flow::Stop = self.emit(SyncSignal::QueueExpired) {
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
