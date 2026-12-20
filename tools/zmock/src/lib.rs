//! Mock Zulip server with fault injection for Zune tests.
//!
//! [`MockServer::spawn`] starts an HTTP/1.1 server on a local port. It answers the endpoints
//! `zapi::ZulipClient` calls, replays fixtures, and injects faults (dropped connections,
//! error statuses, rate limits, delays, queue expiry, out-of-order events). The `zmock` binary
//! wraps the same server for manual runs.
//!
//! The server never logs request data: credentials, `Authorization` headers, emails, and
//! message bodies stay inside the process.

#![forbid(unsafe_code)]

mod fixtures;
mod http;
mod server;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinSet;
use url::Url;

pub use fixtures::{Fixtures, channel_message, direct_message};

use server::{Outcome, Shared, State};

/// `zulip_feature_level` of Zulip 13.5.
pub const FEATURE_LEVEL_13_5: u32 = 517;
/// `zulip_feature_level` of Zulip 9.0, the supported floor.
pub const FEATURE_LEVEL_9_0: u32 = 277;
/// `zulip_feature_level` of Zulip 8.0, which Zune rejects.
pub const FEATURE_LEVEL_8_0: u32 = 237;

#[derive(Debug, thiserror::Error)]
pub enum MockError {
    #[error("unknown command {0:?}; try --help")]
    UnknownCommand(String),
    #[error("invalid argument: {0}")]
    Usage(String),
    #[error("canned response does not match zapi types: {0}")]
    Schema(String),
    #[error("fixture error: {0}")]
    Fixture(String),
    #[error("io error: {0}")]
    Io(String),
    #[error("unknown event queue")]
    UnknownQueue,
}

/// A fault applied to a request, consumed in the order pushed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    /// Close the socket after reading the request, without answering.
    DropConnection,
    /// Answer with this status and a Zulip-style JSON error body.
    Status(u16),
    /// Answer 429 with a `Retry-After` header and a `retry-after` body field.
    RateLimit { retry_after_secs: u64 },
    /// Wait, then handle the request normally.
    Delay(Duration),
    /// Answer the next `GET /events` with HTTP 400 `BAD_EVENT_QUEUE_ID`, whatever the queue.
    BadEventQueueId,
    /// Return the events of the next non-empty `GET /events` response in reverse order.
    OutOfOrderEvents,
}

/// Server settings. Build with [`MockConfig::new`] and adjust the public fields.
#[derive(Debug, Clone)]
pub struct MockConfig {
    pub addr: SocketAddr,
    pub feature_level: u32,
    pub version: String,
    pub username: String,
    pub password: String,
    pub api_key: String,
    pub user_id: u64,
    /// How long `GET /events` waits for events before returning an empty list.
    pub poll_wait: Duration,
    pub fixtures: Fixtures,
}

impl MockConfig {
    pub fn new(feature_level: u32) -> Self {
        Self {
            addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            feature_level,
            version: version_for(feature_level).to_owned(),
            username: "tester@zune.test".to_owned(),
            password: "mock-password".to_owned(),
            api_key: "mock-api-key-0123456789abcdef".to_owned(),
            user_id: fixtures::SELF_USER_ID,
            poll_wait: Duration::from_secs(2),
            fixtures: Fixtures::default(),
        }
    }
}

impl Default for MockConfig {
    fn default() -> Self {
        Self::new(FEATURE_LEVEL_13_5)
    }
}

fn version_for(feature_level: u32) -> &'static str {
    match feature_level {
        ..=237 => "8.0",
        238..=277 => "9.0",
        _ => "13.5",
    }
}

/// A running mock server. Dropping it stops the server; [`MockServer::shutdown`] also waits
/// for the accept loop to finish.
pub struct MockServer {
    addr: SocketAddr,
    shared: Arc<Shared>,
    stop: watch::Sender<bool>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl MockServer {
    /// Binds `config.addr` (port 0 picks a free port) and starts serving.
    pub async fn spawn(config: MockConfig) -> Result<Self, MockError> {
        let listener = TcpListener::bind(config.addr)
            .await
            .map_err(|e| MockError::Io(format!("bind: {}", e.kind())))?;
        let addr = listener
            .local_addr()
            .map_err(|e| MockError::Io(format!("local_addr: {}", e.kind())))?;
        let (stop, stop_rx) = watch::channel(false);
        let shared = Arc::new(Shared::new(
            State::new(config, format!("http://{addr}")),
            stop_rx.clone(),
        ));
        let task = tokio::spawn(accept_loop(listener, shared.clone(), stop_rx));
        Ok(Self {
            addr,
            shared,
            stop,
            task: Some(task),
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The realm URL, e.g. `http://127.0.0.1:41233/`.
    pub fn url(&self) -> Url {
        // A socket address always forms a valid http URL.
        Url::parse(&format!("http://{}/", self.addr)).unwrap_or_else(|_| {
            Url::parse("http://127.0.0.1/").unwrap_or_else(|_| unreachable!("static URL"))
        })
    }

    /// Credentials for the mock Account, ready for `zapi::ZulipClient::new`.
    pub fn credentials(&self) -> zapi::Credentials {
        let st = self.shared.lock();
        zapi::Credentials {
            realm_url: self.url(),
            username: st.config.username.clone(),
            api_key: zapi::SecretString::new(st.config.api_key.clone()),
        }
    }

    /// The mock Account's username and password, for `fetch_api_key` tests.
    pub fn login(&self) -> (String, zapi::SecretString) {
        let st = self.shared.lock();
        (
            st.config.username.clone(),
            zapi::SecretString::new(st.config.password.clone()),
        )
    }

    /// Queues a fault for the next request, whatever its path.
    pub fn push_fault(&self, fault: Fault) {
        self.shared.lock().push_rule(None, fault);
    }

    /// Queues a fault for the next request whose path starts with `path_prefix`.
    pub fn push_fault_for(&self, path_prefix: &str, fault: Fault) {
        self.shared
            .lock()
            .push_rule(Some(path_prefix.to_owned()), fault);
    }

    pub fn clear_faults(&self) {
        self.shared.lock().clear_rules();
    }

    /// Appends events to a queue, assigning ids. Returns the assigned ids.
    pub fn enqueue_events(
        &self,
        queue_id: &str,
        events: Vec<Value>,
    ) -> Result<Vec<i64>, MockError> {
        let ids = self
            .shared
            .lock()
            .enqueue(queue_id, events)
            .ok_or(MockError::UnknownQueue)?;
        self.shared.notify();
        Ok(ids)
    }

    /// Marks a queue expired: later `GET /events` calls get `BAD_EVENT_QUEUE_ID`.
    /// Returns false when the queue does not exist.
    pub fn expire_queue(&self, queue_id: &str) -> bool {
        let found = match self.shared.lock().queues.get_mut(queue_id) {
            Some(queue) => {
                queue.expired = true;
                true
            }
            None => false,
        };
        self.shared.notify();
        found
    }

    /// Ids of queues created by `POST /register` that are still live.
    pub fn live_queues(&self) -> Vec<String> {
        self.shared
            .lock()
            .queues
            .iter()
            .filter(|(_, q)| !q.expired)
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Adds a message object to the history served by `GET /messages`.
    pub fn add_message(&self, message: Value) {
        self.shared.lock().add_message(message);
    }

    /// Serves `bytes` at `/user_uploads/<path>`.
    pub fn add_upload(&self, path: &str, bytes: Vec<u8>) {
        self.shared
            .lock()
            .uploads
            .insert(format!("/user_uploads/{path}"), bytes);
    }

    /// Number of requests received, including faulted ones.
    pub fn request_count(&self) -> u64 {
        self.shared.lock().requests
    }

    /// Stops accepting, closes open connections, and waits for the accept loop.
    pub async fn shutdown(mut self) {
        let _ = self.stop.send(true);
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
    }
}

async fn accept_loop(listener: TcpListener, shared: Arc<Shared>, mut stop: watch::Receiver<bool>) {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                if let Ok((stream, _)) = accepted {
                    connections.spawn(serve_connection(stream, shared.clone()));
                }
            }
            _ = stop.changed() => break,
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
        }
    }
    connections.shutdown().await;
}

async fn serve_connection(mut stream: TcpStream, shared: Arc<Shared>) {
    let mut buf = Vec::new();
    loop {
        let req = match http::read_request(&mut stream, &mut buf).await {
            Ok(Some(req)) => req,
            _ => return,
        };
        match shared.handle(&req).await {
            Outcome::Drop => return,
            Outcome::Respond(resp) => {
                let close = req.wants_close();
                if http::write_response(&mut stream, &resp, close)
                    .await
                    .is_err()
                    || close
                {
                    return;
                }
            }
        }
    }
}

/// Validates the canned (or fixture-backed) responses against `zapi` DTOs and returns one
/// report line per response.
pub fn check(config: &MockConfig) -> Result<Vec<String>, MockError> {
    let realm = format!("http://{}", config.addr);
    let settings = config.fixtures.server_settings.clone().unwrap_or_else(|| {
        fixtures::canned_server_settings(config.feature_level, &config.version, &realm)
    });
    let register = config
        .fixtures
        .register
        .clone()
        .unwrap_or_else(|| fixtures::canned_register(config.feature_level, &config.version));
    let messages = config
        .fixtures
        .messages
        .clone()
        .unwrap_or_else(fixtures::canned_messages);
    let events = if config.fixtures.events.is_empty() {
        fixtures::canned_events()
    } else {
        config.fixtures.events.clone()
    };
    fixtures::validate(&settings, &register, &messages, &events)
}
