//! Keeps one Zulip event queue alive per Account.
//!
//! An [`AccountSupervisor`] registers a queue, long-polls `GET /events`, reconnects with
//! jittered exponential backoff, and re-registers after `BAD_EVENT_QUEUE_ID`, reporting
//! everything as [`SyncSignal`]s. It holds no UI or SQL handles.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use zapi::{
    ApiError, GetMessagesQuery, RegisterRequest, RegisterResponse, SendMessageRequest, ZulipClient,
    ZulipEvent, ZulipEventEnvelope,
};
use zmodel::AccountId;

pub use zmodel::ConnectionState;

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
#[derive(Debug, Clone, PartialEq)]
pub enum SyncCommand {
    FetchHistory(GetMessagesQuery),
    Send(SendMessageRequest),
    /// Deletes the queue and stops the supervisor.
    Shutdown,
}

/// Reports from a supervisor, tagged with the Account on the shared channel.
#[derive(Debug, Clone, PartialEq)]
pub enum SyncSignal {
    Registered(RegisterResponse),
    Event(ZulipEventEnvelope),
    /// The queue was garbage-collected; a new `Registered` follows once re-registration
    /// succeeds, and state derived from the old queue must be replaced.
    QueueExpired,
    /// A failure description without secrets, emails, or message bodies.
    Error(String),
    ConnectionState(ConnectionState),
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

    /// Asks the loop to delete its queue and stop, then waits for it.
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
}

impl Loop {
    fn emit(&self, signal: SyncSignal) -> Flow {
        match self.signals.send((self.account.clone(), signal)) {
            Ok(()) => Flow::Continue,
            Err(_) => Flow::Stop,
        }
    }

    /// Handles a command received mid-request. Returns `Stop` on shutdown.
    fn on_command(&self, command: Option<SyncCommand>) -> Flow {
        match command {
            None | Some(SyncCommand::Shutdown) => Flow::Stop,
            Some(SyncCommand::FetchHistory(_)) => {
                tracing::debug!("history fetch requested; gap-fill lands in M1");
                Flow::Continue
            }
            Some(SyncCommand::Send(_)) => {
                tracing::debug!("send requested; sending lands in M3");
                Flow::Continue
            }
        }
    }

    /// Sleeps for the next backoff delay. Returns `Stop` if shutdown arrives meanwhile.
    async fn backoff(&mut self, attempt: u32, retry_after: Option<u64>) -> Flow {
        let delay = match retry_after {
            Some(secs) => Duration::from_secs(secs).min(self.config.max_backoff),
            None => backoff_delay(attempt, &self.config, self.jitter.next_unit()),
        };
        let state = ConnectionState::Backoff {
            attempt,
            retry_in_ms: u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
        };
        if let Flow::Stop = self.emit(SyncSignal::ConnectionState(state)) {
            return Flow::Stop;
        }
        let sleep = tokio::time::sleep(delay);
        tokio::pin!(sleep);
        loop {
            tokio::select! {
                () = &mut sleep => return Flow::Continue,
                cmd = self.commands.recv() => {
                    if let Flow::Stop = self.on_command(cmd) {
                        return Flow::Stop;
                    }
                }
            }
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

    async fn run(mut self) {
        let mut attempt: u32 = 0;
        'register: loop {
            if let Flow::Stop = self.emit(SyncSignal::ConnectionState(ConnectionState::Connecting))
            {
                return;
            }
            let client = self.client.clone();
            let request = self.register.clone();
            let result = tokio::select! {
                cmd = self.commands.recv() => {
                    if let Flow::Stop = self.on_command(cmd) {
                        return;
                    }
                    continue 'register;
                }
                r = client.register(&request) => r,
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
                let result = tokio::select! {
                    cmd = self.commands.recv() => {
                        if let Flow::Stop = self.on_command(cmd) {
                            let _ = client.delete_queue(&queue_id).await;
                            return;
                        }
                        continue;
                    }
                    r = client.get_events(&queue_id, last_event_id, timeout) => r,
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
                        for envelope in batch.events {
                            last_event_id = last_event_id.max(envelope.id);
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
                        if let Flow::Stop = self.emit(SyncSignal::QueueExpired) {
                            return;
                        }
                        continue 'register;
                    }
                    Err(err) => {
                        if let Flow::Stop = self.fail(err, &mut attempt).await {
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
