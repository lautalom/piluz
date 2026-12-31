//! `AccountSupervisor` against servers that try to make it panic, spin, open unbounded
//! connections, or log their own text. The server here is scripted by hand because `zmock`
//! only serves well-formed queues.

use std::collections::HashMap;
use std::error::Error;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use zapi::{FlagOp, GetMessagesQuery, NarrowTerm, RegisterRequest, ZulipClient};
use zmodel::{AccountId, AccountRequest, AccountResponse, ChannelId, ConversationKey, MessageId};
use zsync::{
    AccountSupervisor, ConnectionState, MediaFetchError, MediaFetchErrorKind, SyncCommand,
    SyncConfig, SyncSignal,
};

type TestResult = Result<(), Box<dyn Error>>;

/// Upper bound for any single wait.
const WAIT: Duration = Duration::from_secs(20);
/// `MAX_INFLIGHT_PAGES`, `MAX_INFLIGHT_MEDIA`, and `MAX_INFLIGHT_WRITES`.
const INFLIGHT_CAP: usize = 32;
/// `MAX_WAITING`.
const WAITING_CAP: usize = 1024;
/// Serializes the tests that open 32 or more sockets against every other test in this binary, so
/// the suite stays under macOS's default `ulimit -n 256` soft limit.
static SOCKET_GATE: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

const EVENTS: &str = "/api/v1/events";
const REGISTER: &str = "/api/v1/register";
const MESSAGES: &str = "/api/v1/messages";
const FLAGS: &str = "/api/v1/messages/flags";

const OK: &str = r#"{"result":"success","msg":""}"#;
const NO_EVENTS: &str = r#"{"result":"success","msg":"","events":[]}"#;
const BAD_QUEUE: &str = r#"{"result":"error","code":"BAD_EVENT_QUEUE_ID","msg":"Bad event queue ID: q","queue_id":"q"}"#;
const NO_MESSAGES: &str = r#"{"result":"success","msg":"","messages":[],"found_oldest":true,"found_newest":true,"found_anchor":true,"history_limited":false,"anchor":0}"#;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn register_json(longpoll_secs: u64) -> String {
    format!(
        r#"{{"result":"success","msg":"","queue_id":"q","last_event_id":-1,
        "zulip_feature_level":517,"zulip_version":"13.5",
        "event_queue_longpoll_timeout_seconds":{longpoll_secs}}}"#
    )
}

type Answer = (u16, String);
type Handler =
    Arc<dyn Fn(Request) -> Pin<Box<dyn Future<Output = Answer> + Send>> + Send + Sync + 'static>;

struct Request {
    path: String,
    /// How many requests for this path arrived before this one.
    nth: usize,
}

#[derive(Default)]
struct Stats {
    /// Arrival times by path, without the query.
    arrivals: HashMap<String, Vec<Instant>>,
    running: HashMap<String, usize>,
    most_running: HashMap<String, usize>,
}

struct Server {
    url: String,
    stats: Arc<Mutex<Stats>>,
    shutdown: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl Server {
    async fn spawn<F, Fut>(handler: F) -> Result<Self, Box<dyn Error>>
    where
        F: Fn(Request) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Answer> + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/", listener.local_addr()?);
        let stats = Arc::new(Mutex::new(Stats::default()));
        let shared = stats.clone();
        let handler: Handler = Arc::new(move |req| Box::pin(handler(req)));
        let (shutdown, stop_rx) = watch::channel(false);
        let task = tokio::spawn(async move {
            let mut accept_stop = stop_rx.clone();
            loop {
                tokio::select! {
                    _ = accept_stop.wait_for(|done| *done) => break,
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else {
                            break;
                        };
                        let mut conn_stop = stop_rx.clone();
                        let shared = shared.clone();
                        let handler = handler.clone();
                        tokio::spawn(async move {
                            tokio::select! {
                                _ = conn_stop.wait_for(|done| *done) => {}
                                _ = serve(stream, shared, handler) => {}
                            }
                        });
                    }
                }
            }
        });
        Ok(Self {
            url,
            stats,
            shutdown,
            task,
        })
    }

    fn stop(&self) {
        let _ = self.shutdown.send(true);
        self.task.abort();
    }

    fn count(&self, path: &str) -> usize {
        lock(&self.stats).arrivals.get(path).map_or(0, Vec::len)
    }

    /// Time between each request for `path` and the one before it.
    fn gaps(&self, path: &str) -> Vec<Duration> {
        let stats = lock(&self.stats);
        let arrivals = stats.arrivals.get(path).map_or(&[][..], Vec::as_slice);
        arrivals.windows(2).map(|w| w[1] - w[0]).collect()
    }

    fn most_running(&self, path: &str) -> usize {
        let stats = lock(&self.stats);
        stats.most_running.get(path).copied().unwrap_or(0)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Reads one whole request and returns its method and its path without the query.
async fn read_request_line(stream: &mut TcpStream) -> std::io::Result<(String, String)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let length: usize = head
        .lines()
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.trim().parse().ok())
        .unwrap_or(0);
    while buf.len() < head_end + 4 + length {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let mut words = head.split(' ');
    let method = words.next().unwrap_or_default().to_owned();
    let target = words.next().unwrap_or_default();
    let path = target.split('?').next().unwrap_or_default().to_owned();
    Ok((method, path))
}

async fn serve(mut stream: TcpStream, stats: Arc<Mutex<Stats>>, handler: Handler) {
    let Ok((method, path)) = read_request_line(&mut stream).await else {
        return;
    };
    let nth = {
        let mut stats = lock(&stats);
        let arrivals = stats.arrivals.entry(path.clone()).or_default();
        arrivals.push(Instant::now());
        let nth = arrivals.len() - 1;
        let running = stats.running.entry(path.clone()).or_default();
        *running += 1;
        let running = *running;
        let most = stats.most_running.entry(path.clone()).or_default();
        *most = running.max(*most);
        nth
    };
    // Deleting the queue on shutdown is answered at once. A handler that treats every
    // `/events` request as a long-poll would hold it until the client gives up.
    let (status, body) = if method == "DELETE" && path == EVENTS {
        (200, OK.to_owned())
    } else {
        handler(Request {
            path: path.clone(),
            nth,
        })
        .await
    };
    // Before the answer goes out, so a request it triggers is never counted as concurrent.
    if let Some(running) = lock(&stats).running.get_mut(&path) {
        *running -= 1;
    }
    let head = format!(
        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(body.as_bytes()).await;
}

/// An idle long-poll: never answers within a test.
async fn idle_poll() -> Answer {
    tokio::time::sleep(Duration::from_secs(60)).await;
    (200, NO_EVENTS.to_owned())
}

struct Session {
    server: Server,
    sup: AccountSupervisor,
    rx: mpsc::UnboundedReceiver<(AccountId, SyncSignal)>,
    seen: Vec<SyncSignal>,
}

impl Session {
    fn start(server: Server, min_ms: u64, max_ms: u64) -> Result<Self, Box<dyn Error>> {
        let client = ZulipClient::new(zapi::Credentials {
            realm_url: server.url.parse()?,
            username: "tester@zune.test".to_owned(),
            api_key: zapi::SecretString::new("scripted-key"),
        })?;
        let config = SyncConfig {
            min_backoff: Duration::from_millis(min_ms),
            max_backoff: Duration::from_millis(max_ms),
            ..SyncConfig::default()
        };
        let (tx, rx) = mpsc::unbounded_channel();
        let account = AccountId("acct-hardening".to_owned());
        let sup = AccountSupervisor::spawn(account, client, RegisterRequest::default(), config, tx);
        Ok(Self {
            server,
            sup,
            rx,
            seen: Vec::new(),
        })
    }

    /// Receives signals until `n` of them, counted from the start, match `pred`.
    async fn wait_for(&mut self, n: usize, pred: impl Fn(&SyncSignal) -> bool) -> TestResult {
        let deadline = tokio::time::Instant::now() + WAIT;
        while self.count(&pred) < n {
            let item = tokio::time::timeout_at(deadline, self.rx.recv()).await?;
            self.seen.push(item.ok_or("signal channel closed")?.1);
        }
        Ok(())
    }

    /// Receives signals for `time`.
    async fn collect_for(&mut self, time: Duration) -> TestResult {
        let deadline = tokio::time::Instant::now() + time;
        while let Ok(item) = tokio::time::timeout_at(deadline, self.rx.recv()).await {
            self.seen.push(item.ok_or("signal channel closed")?.1);
        }
        Ok(())
    }

    fn count(&self, pred: impl Fn(&SyncSignal) -> bool) -> usize {
        self.seen.iter().filter(|s| pred(s)).count()
    }

    fn backoff_attempts(&self) -> Vec<u32> {
        self.seen
            .iter()
            .filter_map(|s| match s {
                SyncSignal::ConnectionState(ConnectionState::Backoff { attempt, .. }) => {
                    Some(*attempt)
                }
                _ => None,
            })
            .collect()
    }

    async fn stop(self) -> TestResult {
        tokio::time::timeout(WAIT, self.sup.shutdown()).await?;
        self.server.stop();
        Ok(())
    }
}

fn is_connected(s: &SyncSignal) -> bool {
    matches!(s, SyncSignal::ConnectionState(ConnectionState::Connected))
}

fn message_event(id: i64) -> String {
    format!(
        r#"{{"id":{id},"type":"message","flags":[],"message":{{"id":{},"sender_id":11,
        "type":"stream","stream_id":5,"subject":"t","display_recipient":"general",
        "content":"<p>x</p>","timestamp":1700000000}}}}"#,
        1000 + id
    )
}

fn events_json(events: &str) -> String {
    format!(r#"{{"result":"success","msg":"","events":[{events}]}}"#)
}

fn fetch_history() -> SyncCommand {
    SyncCommand::Request(AccountRequest::FetchHistory {
        conversation: ConversationKey::channel_topic(ChannelId(5), "t"),
        query: GetMessagesQuery::newest(vec![NarrowTerm::channel(5)], 10),
    })
}

fn mark_flags(id: u64) -> SyncCommand {
    SyncCommand::Request(AccountRequest::MarkFlags {
        message_ids: vec![MessageId(id)],
        op: FlagOp::Add,
        flag: "read".to_owned(),
    })
}

#[tokio::test]
async fn a_huge_longpoll_timeout_does_not_panic_the_loop() -> TestResult {
    let _gate = SOCKET_GATE.read().await;
    let server = Server::spawn(|req| async move {
        match (req.path.as_str(), req.nth) {
            (REGISTER, _) => (200, register_json(u64::MAX)),
            (EVENTS, 0) => (200, events_json(&message_event(0))),
            (EVENTS, _) => idle_poll().await,
            _ => (200, OK.to_owned()),
        }
    })
    .await?;
    let mut s = Session::start(server, 20, 100)?;
    s.wait_for(1, |s| matches!(s, SyncSignal::Event(_))).await?;
    assert!(!s.sup.is_finished());
    s.stop().await
}

#[tokio::test]
async fn queues_that_expire_at_once_are_re_registered_with_backoff() -> TestResult {
    let _gate = SOCKET_GATE.read().await;
    let server = Server::spawn(|req| async move {
        match req.path.as_str() {
            REGISTER => (200, register_json(90)),
            EVENTS => (400, BAD_QUEUE.to_owned()),
            _ => (200, OK.to_owned()),
        }
    })
    .await?;
    let mut s = Session::start(server, 100, 1_000)?;
    s.collect_for(Duration::from_millis(1_500)).await?;
    // The first expiry re-registers at once. The pauses after it are at least 100, 200, 400,
    // and 500 ms (half of 200, 400, 800, and 1000 ms), so at most six queues fit.
    let registrations = s.server.count(REGISTER);
    assert!((3..=6).contains(&registrations), "{registrations} queues");
    let attempts = s.backoff_attempts();
    assert!(attempts.len() >= 2, "{attempts:?}");
    assert_eq!(attempts, (2..2 + attempts.len() as u32).collect::<Vec<_>>());
    // Nothing but the two connection states separates the first expiry and the second queue.
    let expired = s
        .seen
        .iter()
        .position(|s| matches!(s, SyncSignal::QueueExpired))
        .ok_or("no QueueExpired")?;
    assert!(
        matches!(
            s.seen[expired + 1],
            SyncSignal::ConnectionState(ConnectionState::Connecting)
        ),
        "{:?}",
        s.seen[expired + 1]
    );
    s.stop().await
}

#[tokio::test]
async fn an_event_before_each_expiry_does_not_skip_the_backoff() -> TestResult {
    let _gate = SOCKET_GATE.read().await;
    let server = Server::spawn(|req| async move {
        match (req.path.as_str(), req.nth % 2) {
            (REGISTER, _) => (200, register_json(90)),
            // Every queue delivers one made-up event, then expires on the next poll.
            (EVENTS, 0) => (200, events_json(r#"{"id":0,"type":"made_up"}"#)),
            (EVENTS, _) => (400, BAD_QUEUE.to_owned()),
            _ => (200, OK.to_owned()),
        }
    })
    .await?;
    let mut s = Session::start(server, 200, 1_000)?;
    s.collect_for(Duration::from_secs(2)).await?;
    // After the first, pauses of at least 200, 400, 500, and 500 ms.
    let registrations = s.server.count(REGISTER);
    assert!((3..=6).contains(&registrations), "{registrations} queues");
    assert!(s.count(|s| matches!(s, SyncSignal::Event(_))) >= 2);
    let attempts = s.backoff_attempts();
    assert!(!attempts.is_empty());
    assert_eq!(attempts, (2..2 + attempts.len() as u32).collect::<Vec<_>>());
    s.stop().await
}

#[tokio::test]
async fn an_expiry_after_delivering_events_for_a_while_recovers_at_once() -> TestResult {
    let _gate = SOCKET_GATE.read().await;
    let server = Server::spawn(|req| async move {
        match (req.path.as_str(), req.nth % 2) {
            (REGISTER, _) => (200, register_json(90)),
            (EVENTS, 0) => (200, events_json(&message_event(0))),
            (EVENTS, _) => {
                tokio::time::sleep(Duration::from_millis(120)).await;
                (400, BAD_QUEUE.to_owned())
            }
            _ => (200, OK.to_owned()),
        }
    })
    .await?;
    // Longer than `min_backoff`, far shorter than `max_backoff`.
    let mut s = Session::start(server, 100, 60_000)?;
    s.wait_for(4, |s| matches!(s, SyncSignal::QueueExpired))
        .await?;
    assert_eq!(s.backoff_attempts(), [0u32; 0]);
    s.stop().await
}

#[tokio::test]
async fn an_expiry_after_a_long_enough_life_is_not_held_against_the_server() -> TestResult {
    let _gate = SOCKET_GATE.read().await;
    let server = Server::spawn(|req| async move {
        match req.path.as_str() {
            REGISTER => (200, register_json(90)),
            EVENTS => {
                tokio::time::sleep(Duration::from_millis(120)).await;
                (400, BAD_QUEUE.to_owned())
            }
            _ => (200, OK.to_owned()),
        }
    })
    .await?;
    let mut s = Session::start(server, 20, 100)?;
    s.wait_for(4, |s| matches!(s, SyncSignal::QueueExpired))
        .await?;
    assert_eq!(s.backoff_attempts(), [0u32; 0]);
    s.stop().await
}

/// Serves `body(n)` at once to the n-th `GET /events` and checks that polling slows down.
async fn no_news(case: &str, body: impl Fn(usize) -> String + Send + Sync + 'static) -> TestResult {
    let server = Server::spawn(move |req| {
        let answer = match req.path.as_str() {
            REGISTER => register_json(90),
            EVENTS => body(req.nth),
            _ => OK.to_owned(),
        };
        async move { (200, answer) }
    })
    .await?;
    let mut s = Session::start(server, 200, 1_000)?;
    s.collect_for(Duration::from_secs(2)).await?;
    // Two polls at once, then pauses of at least 100, 200, 400, 500, and 500 ms.
    let polls = s.server.count(EVENTS);
    assert!((3..=7).contains(&polls), "{case}: {polls} polls");
    for (gap, at_least) in s.server.gaps(EVENTS).iter().skip(1).zip([100, 200, 400]) {
        assert!(*gap >= Duration::from_millis(at_least), "{case}: {gap:?}");
    }
    // The Account stays connected: `Backoff` would block sends and edits.
    assert_eq!(s.backoff_attempts(), [0u32; 0], "{case}");
    assert_eq!(s.count(is_connected), 1, "{case}");
    assert_eq!(s.count(|s| matches!(s, SyncSignal::Event(_))), 0, "{case}");
    assert_eq!(s.count(|s| matches!(s, SyncSignal::Error(_))), 0, "{case}");
    s.stop().await
}

#[tokio::test]
async fn polls_that_return_at_once_without_news_back_off() -> TestResult {
    let _gate = SOCKET_GATE.read().await;
    let stale = events_json(&format!("{},{}", message_event(-1), message_event(-5)));
    tokio::try_join!(
        no_news("empty", |_| NO_EVENTS.to_owned()),
        no_news("stale", move |_| stale.clone()),
        no_news("heartbeat", |n| {
            events_json(&format!(r#"{{"id":{n},"type":"heartbeat"}}"#))
        }),
    )?;
    Ok(())
}

#[tokio::test]
async fn news_after_empty_polls_resets_the_pacing() -> TestResult {
    let _gate = SOCKET_GATE.read().await;
    let server = Server::spawn(|req| async move {
        match (req.path.as_str(), req.nth) {
            (REGISTER, _) => (200, register_json(90)),
            // Three quick empty polls, one event, then two more before going idle.
            (EVENTS, 3) => (200, events_json(&message_event(0))),
            (EVENTS, 0..=5) => (200, NO_EVENTS.to_owned()),
            (EVENTS, _) => idle_poll().await,
            _ => (200, OK.to_owned()),
        }
    })
    .await?;
    let mut s = Session::start(server, 300, 5_000)?;
    let deadline = Instant::now() + WAIT;
    while s.server.count(EVENTS) < 7 {
        assert!(Instant::now() < deadline, "polling stopped");
        s.collect_for(Duration::from_millis(5)).await?;
    }
    let gaps = s.server.gaps(EVENTS);
    let ms = Duration::from_millis;
    assert!(gaps[1] >= ms(150) && gaps[2] >= ms(300), "{gaps:?}");
    // The first pause again (150 to 300 ms). Without the reset it would be 600 ms or more.
    assert!(gaps[5] >= ms(150) && gaps[5] < ms(600), "{gaps:?}");
    assert_eq!(s.backoff_attempts(), [0u32; 0]);
    assert_eq!(s.count(is_connected), 1);
    s.stop().await
}

#[tokio::test]
async fn fetches_and_writes_run_at_most_32_at_a_time() -> TestResult {
    let _gate = SOCKET_GATE.write().await;
    const EACH: usize = 100;
    let server = Server::spawn(|req| async move {
        match req.path.as_str() {
            REGISTER => (200, register_json(90)),
            EVENTS => idle_poll().await,
            MESSAGES => {
                tokio::time::sleep(Duration::from_millis(100)).await;
                (200, NO_MESSAGES.to_owned())
            }
            FLAGS => {
                tokio::time::sleep(Duration::from_millis(100)).await;
                (200, OK.to_owned())
            }
            _ => (200, OK.to_owned()),
        }
    })
    .await?;
    let mut s = Session::start(server, 20, 100)?;
    s.wait_for(1, is_connected).await?;
    for n in 0..EACH {
        s.sup.send(fetch_history())?;
        s.sup.send(mark_flags(n as u64))?;
    }
    // Every command still runs and reports.
    s.wait_for(EACH, |s| {
        matches!(
            s,
            SyncSignal::Response(AccountResponse::HistoryLoaded { .. })
        )
    })
    .await?;
    s.wait_for(EACH, |s| {
        matches!(
            s,
            SyncSignal::Response(AccountResponse::FlagsUpdated { result: Ok(()), .. })
        )
    })
    .await?;
    for path in [MESSAGES, FLAGS] {
        assert_eq!(s.server.count(path), EACH, "{path}");
        let most = s.server.most_running(path);
        assert!(most <= INFLIGHT_CAP, "{path}: {most} at once");
        assert!(most > 1, "{path}: ran one at a time");
    }
    s.stop().await
}

#[tokio::test]
async fn commands_past_the_waiting_limit_are_refused_with_a_result() -> TestResult {
    let _gate = SOCKET_GATE.write().await;
    const EXTRA: usize = 10;
    let server = Server::spawn(|req| async move {
        match req.path.as_str() {
            REGISTER => (200, register_json(90)),
            _ => idle_poll().await,
        }
    })
    .await?;
    let mut s = Session::start(server, 20, 100)?;
    s.wait_for(1, is_connected).await?;
    for n in 0..INFLIGHT_CAP + WAITING_CAP + EXTRA {
        s.sup.send(SyncCommand::FetchMedia {
            url: format!("/user_uploads/1/{n}.png"),
        })?;
        s.sup.send(mark_flags(n as u64))?;
    }
    s.wait_for(EXTRA, |s| matches!(s, SyncSignal::MediaFetched { .. }))
        .await?;
    s.wait_for(EXTRA, |s| {
        matches!(
            s,
            SyncSignal::Response(AccountResponse::FlagsUpdated { .. })
        )
    })
    .await?;
    s.collect_for(Duration::from_millis(100)).await?;
    // The newest commands are the ones refused, and nothing else reported.
    let media: Vec<&str> = s
        .seen
        .iter()
        .filter_map(|s| match s {
            SyncSignal::MediaFetched { url, result } => {
                let err = result.as_ref().err()?;
                assert_eq!(err.message, "too many pending requests");
                assert_eq!(err.kind, MediaFetchErrorKind::Transient);
                Some(url.as_str())
            }
            _ => None,
        })
        .collect();
    let first = INFLIGHT_CAP + WAITING_CAP;
    let expected: Vec<String> = (first..first + EXTRA)
        .map(|n| format!("/user_uploads/1/{n}.png"))
        .collect();
    assert_eq!(media, expected);
    // Each refusal names the messages it was for.
    for n in first..first + EXTRA {
        let flags = SyncSignal::Response(AccountResponse::FlagsUpdated {
            message_ids: vec![MessageId(n as u64)],
            op: FlagOp::Add,
            flag: "read".to_owned(),
            result: Err("too many pending requests".to_owned()),
        });
        assert_eq!(s.count(|s| *s == flags), 1, "{n}");
    }
    // Shutdown drops everything that is running or waiting.
    let started = Instant::now();
    s.sup.send(SyncCommand::Shutdown)?;
    while tokio::time::timeout(WAIT, s.rx.recv()).await?.is_some() {}
    assert!(started.elapsed() < Duration::from_secs(8));
    s.server.stop();
    drop(s);
    tokio::task::yield_now().await;
    Ok(())
}

#[tokio::test]
async fn a_queue_expiry_drops_waiting_fetches_but_keeps_waiting_writes() -> TestResult {
    let _gate = SOCKET_GATE.write().await;
    const EACH: usize = 50;
    // `false` holds the first poll and every fetch and write; `true` lets them answer.
    let (expire, expired) = watch::channel(false);
    let (release, released) = watch::channel(false);
    let server = Server::spawn(move |req| {
        let (mut expired, mut released) = (expired.clone(), released.clone());
        async move {
            match (req.path.as_str(), req.nth) {
                (REGISTER, _) => (200, register_json(90)),
                (EVENTS, 0) => {
                    let _ = expired.wait_for(|go| *go).await;
                    (400, BAD_QUEUE.to_owned())
                }
                (MESSAGES, _) => {
                    let _ = released.wait_for(|go| *go).await;
                    (200, NO_MESSAGES.to_owned())
                }
                (FLAGS, _) => {
                    let _ = released.wait_for(|go| *go).await;
                    (200, OK.to_owned())
                }
                _ => idle_poll().await,
            }
        }
    })
    .await?;
    let mut s = Session::start(server, 20, 100)?;
    s.wait_for(1, is_connected).await?;
    for n in 0..EACH {
        s.sup.send(fetch_history())?;
        s.sup.send(mark_flags(n as u64))?;
    }
    let deadline = Instant::now() + WAIT;
    while s.server.count(MESSAGES) < INFLIGHT_CAP || s.server.count(FLAGS) < INFLIGHT_CAP {
        assert!(Instant::now() < deadline, "the first 32 did not start");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    expire.send(true)?;
    s.wait_for(2, |s| matches!(s, SyncSignal::Registered { .. }))
        .await?;
    release.send(true)?;
    s.wait_for(EACH, |s| {
        matches!(
            s,
            SyncSignal::Response(AccountResponse::FlagsUpdated { result: Ok(()), .. })
        )
    })
    .await?;
    s.collect_for(Duration::from_millis(200)).await?;
    assert_eq!(s.server.count(MESSAGES), INFLIGHT_CAP);
    assert_eq!(
        s.count(|s| matches!(
            s,
            SyncSignal::Response(AccountResponse::HistoryLoaded { .. })
        )),
        0
    );
    // The aborted fetches made room again.
    s.sup.send(fetch_history())?;
    s.wait_for(1, |s| {
        matches!(
            s,
            SyncSignal::Response(AccountResponse::HistoryLoaded { .. })
        )
    })
    .await?;
    s.stop().await
}

#[tokio::test]
async fn server_error_text_never_reaches_an_error_signal() -> TestResult {
    let _gate = SOCKET_GATE.read().await;
    let msg = format!(
        "Invalid narrow operand 'my private plan' at https://files.zune.test/a?sig=s1gn \
         /user_uploads/temporary/T0k3n/a.png secret=s3cr3t {}",
        "filler ".repeat(10 * 1024)
    );
    assert!(msg.len() > 64 * 1024);
    let error = format!(r#"{{"result":"error","code":"BAD_REQUEST","msg":"{msg}"}}"#);
    let server = Server::spawn(move |req| {
        let error = error.clone();
        async move {
            match (req.path.as_str(), req.nth) {
                // One failed registration and one failed poll go through `Loop::fail`.
                (REGISTER | EVENTS, 0) => (400, error),
                (REGISTER, _) => (200, register_json(90)),
                (EVENTS, _) => idle_poll().await,
                _ => (400, error),
            }
        }
    })
    .await?;
    let mut s = Session::start(server, 20, 100)?;
    s.wait_for(2, |s| matches!(s, SyncSignal::Error(_))).await?;
    s.sup.send(fetch_history())?;
    s.sup
        .send(SyncCommand::Request(AccountRequest::FetchChannelTopics {
            channel_id: ChannelId(5),
            allow_empty_topic_name: true,
        }))?;
    s.wait_for(1, |s| {
        matches!(
            s,
            SyncSignal::Response(AccountResponse::HistoryFailed { .. })
        )
    })
    .await?;
    s.wait_for(1, |s| {
        matches!(
            s,
            SyncSignal::Response(AccountResponse::TopicsFailed { .. })
        )
    })
    .await?;
    for signal in &s.seen {
        if let SyncSignal::Error(text)
        | SyncSignal::Response(
            AccountResponse::HistoryFailed { error: text, .. }
            | AccountResponse::TopicsFailed { error: text, .. },
        ) = signal
        {
            assert_eq!(text, "HTTP 400 (BAD_REQUEST)");
        }
    }
    assert_eq!(s.count(|s| matches!(s, SyncSignal::Error(_))), 2);
    for (url, expected) in [
        ("/user_uploads/1/a.png", "HTTP 400"),
        ("https://evil.test/user_uploads/1/a.png", "invalid URL"),
    ] {
        s.sup.send(SyncCommand::FetchMedia {
            url: url.to_owned(),
        })?;
        let failed = SyncSignal::MediaFetched {
            url: url.to_owned(),
            result: Err(MediaFetchError {
                kind: MediaFetchErrorKind::Permanent,
                message: expected.to_owned(),
            }),
        };
        s.wait_for(
            1,
            |s| matches!(s, SyncSignal::MediaFetched { url: u, .. } if u == url),
        )
        .await?;
        assert_eq!(s.count(|s| *s == failed), 1, "{:?}", s.seen.last());
    }
    s.stop().await
}

#[tokio::test]
async fn topics_lane_caps_concurrency_at_four() -> TestResult {
    let _gate = SOCKET_GATE.read().await;
    const TOPICS_REQ: &str = "/api/v1/users/me/1/topics";
    let (release, released) = watch::channel(false);
    let server = Server::spawn(move |req| {
        let mut released_c = released.clone();
        async move {
            if req.path == REGISTER {
                (200, register_json(90))
            } else if req.path == EVENTS {
                idle_poll().await
            } else if req.path.contains("/topics") {
                let _ = released_c.wait_for(|go| *go).await;
                (
                    200,
                    r#"{"result":"success","msg":"","topics":[]}"#.to_owned(),
                )
            } else {
                (200, OK.to_owned())
            }
        }
    })
    .await?;
    let mut s = Session::start(server, 20, 100)?;
    s.wait_for(1, is_connected).await?;
    for _ in 0..10 {
        s.sup
            .send(SyncCommand::Request(AccountRequest::FetchChannelTopics {
                channel_id: zmodel::ChannelId(1),
                allow_empty_topic_name: true,
            }))?;
    }
    let deadline = Instant::now() + WAIT;
    while s.server.count(TOPICS_REQ) < 4 {
        assert!(Instant::now() < deadline, "the first 4 did not start");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    s.collect_for(Duration::from_millis(80)).await?;
    assert_eq!(s.server.count(TOPICS_REQ), 4);
    assert_eq!(s.server.most_running(TOPICS_REQ), 4);
    release.send(true)?;
    s.wait_for(10, |sig| {
        matches!(
            sig,
            SyncSignal::Response(AccountResponse::TopicsLoaded { .. })
        )
    })
    .await?;
    assert_eq!(s.server.count(TOPICS_REQ), 10);
    assert_eq!(s.server.most_running(TOPICS_REQ), 4);
    s.stop().await
}

#[tokio::test]
async fn channel_writes_overflow_emits_failure_signals() -> TestResult {
    let _gate = SOCKET_GATE.read().await;
    let release = Arc::new(tokio::sync::Notify::new());
    let release_s = release.clone();
    let server = Server::spawn(move |req| {
        let release_c = release_s.clone();
        async move {
            if req.path == REGISTER {
                (200, register_json(90))
            } else if req.path == EVENTS {
                idle_poll().await
            } else if req.path.contains("/subscriptions") {
                release_c.notified().await;
                (200, OK.to_owned())
            } else {
                (200, OK.to_owned())
            }
        }
    })
    .await?;
    let mut s = Session::start(server, 20, 100)?;
    s.wait_for(1, is_connected).await?;
    // 1 in flight + 1024 waiting fills channel_writes.
    for _ in 0..=WAITING_CAP {
        s.sup
            .send(SyncCommand::Request(AccountRequest::SetChannelMuted {
                channel_id: zmodel::ChannelId(5),
                muted: true,
                previous_muted: false,
            }))?;
    }
    s.sup
        .send(SyncCommand::Request(AccountRequest::SetChannelMuted {
            channel_id: zmodel::ChannelId(6),
            muted: true,
            previous_muted: false,
        }))?;
    s.sup
        .send(SyncCommand::Request(AccountRequest::SubscribeChannel {
            channel_id: zmodel::ChannelId(7),
            name: "seven".to_owned(),
        }))?;
    s.sup
        .send(SyncCommand::Request(AccountRequest::UpdateUserTopic {
            channel_id: zmodel::ChannelId(8),
            topic: "t".to_owned(),
            policy: zmodel::VisibilityPolicy::Muted,
            previous_policy: zmodel::VisibilityPolicy::None,
        }))?;
    s.wait_for(1, |sig| {
        matches!(sig, SyncSignal::Response(AccountResponse::ChannelMuteUpdated { channel_id, result: Err(_), .. }) if *channel_id == zmodel::ChannelId(6))
    })
    .await?;
    s.wait_for(1, |sig| {
        matches!(sig, SyncSignal::Response(AccountResponse::ChannelSubscriptionFinished { channel_id, result: Err(_), .. }) if *channel_id == zmodel::ChannelId(7))
    })
    .await?;
    s.wait_for(1, |sig| {
        matches!(sig, SyncSignal::Response(AccountResponse::TopicVisibilityUpdated { channel_id, result: Err(_), .. }) if *channel_id == zmodel::ChannelId(8))
    })
    .await?;
    release.notify_waiters();
    s.sup.send(SyncCommand::Shutdown)?;
    while tokio::time::timeout(WAIT, s.rx.recv()).await?.is_some() {}
    s.server.stop();
    Ok(())
}

#[tokio::test]
async fn set_typing_drops_silently_when_writes_lane_is_full() -> TestResult {
    let _gate = SOCKET_GATE.write().await;
    let release = Arc::new(tokio::sync::Notify::new());
    let release_s = release.clone();
    let server = Server::spawn(move |req| {
        let release_c = release_s.clone();
        async move {
            if req.path == REGISTER {
                (200, register_json(90))
            } else if req.path == EVENTS {
                idle_poll().await
            } else {
                release_c.notified().await;
                (200, OK.to_owned())
            }
        }
    })
    .await?;
    let mut s = Session::start(server, 20, 100)?;
    s.wait_for(1, is_connected).await?;
    for n in 0..INFLIGHT_CAP + WAITING_CAP {
        s.sup.send(mark_flags(n as u64))?;
    }
    s.sup.send(SyncCommand::Request(AccountRequest::SetTyping {
        request: zapi::TypingRequest {
            op: zapi::TypingOp::Start,
            to: zapi::MessageDestination::Channel {
                channel_id: 5,
                topic: "t".to_owned(),
            },
        },
    }))?;
    let sentinel = MessageId(999_999);
    s.sup.send(mark_flags(sentinel.0))?;
    s.wait_for(1, |sig| {
        matches!(
            sig,
            SyncSignal::Response(AccountResponse::FlagsUpdated {
                message_ids,
                result: Err(_),
                ..
            }) if message_ids.as_slice() == [sentinel]
        )
    })
    .await?;
    assert_eq!(s.count(|sig| matches!(sig, SyncSignal::Error(_))), 0);
    assert_eq!(
        s.count(|sig| matches!(
            sig,
            SyncSignal::Response(AccountResponse::FlagsUpdated { result: Err(_), .. })
        )),
        1
    );
    release.notify_waiters();
    s.sup.send(SyncCommand::Shutdown)?;
    while tokio::time::timeout(WAIT, s.rx.recv()).await?.is_some() {}
    s.server.stop();
    Ok(())
}

#[tokio::test]
async fn star_writes_overflow_emits_flags_updated_error() -> TestResult {
    let _gate = SOCKET_GATE.read().await;
    let release = Arc::new(tokio::sync::Notify::new());
    let release_s = release.clone();
    let server = Server::spawn(move |req| {
        let release_c = release_s.clone();
        async move {
            if req.path == REGISTER {
                (200, register_json(90))
            } else if req.path == EVENTS {
                idle_poll().await
            } else if req.path.contains("/messages/flags") {
                release_c.notified().await;
                (200, OK.to_owned())
            } else {
                (200, OK.to_owned())
            }
        }
    })
    .await?;
    let mut s = Session::start(server, 20, 100)?;
    s.wait_for(1, is_connected).await?;
    let star = |id: u64| {
        SyncCommand::Request(AccountRequest::MarkFlags {
            message_ids: vec![MessageId(id)],
            op: zapi::FlagOp::Add,
            flag: "starred".to_owned(),
        })
    };
    for n in 0..=WAITING_CAP {
        s.sup.send(star(n as u64))?;
    }
    let overflow = MessageId(999_999);
    s.sup.send(star(overflow.0))?;
    s.wait_for(1, |sig| {
        matches!(
            sig,
            SyncSignal::Response(AccountResponse::FlagsUpdated {
                message_ids,
                flag,
                result: Err(_),
                ..
            }) if flag == "starred" && message_ids.as_slice() == [overflow]
        )
    })
    .await?;
    release.notify_waiters();
    s.sup.send(SyncCommand::Shutdown)?;
    while tokio::time::timeout(WAIT, s.rx.recv()).await?.is_some() {}
    s.server.stop();
    Ok(())
}

#[tokio::test]
async fn fetch_rate_limit_pause_survives_queue_expiry() -> TestResult {
    let _gate = SOCKET_GATE.read().await;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let expired = Arc::new(AtomicBool::new(false));
    let expire_now = Arc::new(tokio::sync::Notify::new());
    let msg_hits = Arc::new(AtomicUsize::new(0));
    let hit_times: Arc<Mutex<Vec<Instant>>> = Arc::new(Mutex::new(Vec::new()));
    let (expired_s, expire_s, msg_hits_s, times_s) = (
        expired.clone(),
        expire_now.clone(),
        msg_hits.clone(),
        hit_times.clone(),
    );
    let server = Server::spawn(move |req| {
        let (expired_c, expire_c, msg_hits_c, times_c) = (
            expired_s.clone(),
            expire_s.clone(),
            msg_hits_s.clone(),
            times_s.clone(),
        );
        async move {
            match req.path.as_str() {
                REGISTER => (200, register_json(90)),
                EVENTS => {
                    if !expired_c.swap(true, Ordering::SeqCst) {
                        expire_c.notified().await;
                        (
                            400,
                            r#"{"result":"error","msg":"bad queue","code":"BAD_EVENT_QUEUE_ID"}"#
                                .to_owned(),
                        )
                    } else {
                        idle_poll().await
                    }
                }
                MESSAGES => {
                    let n = msg_hits_c.fetch_add(1, Ordering::SeqCst) + 1;
                    lock(&times_c).push(Instant::now());
                    if n == 1 {
                        (
                            429,
                            r#"{"result":"error","msg":"slow down","code":"RATE_LIMIT_HIT","retry-after":1}"#
                                .to_owned(),
                        )
                    } else {
                        (200, NO_MESSAGES.to_owned())
                    }
                }
                _ => (200, OK.to_owned()),
            }
        }
    })
    .await?;
    let mut s = Session::start(server, 20, 1_000)?;
    s.wait_for(1, is_connected).await?;
    s.sup.send(fetch_history())?;
    s.wait_for(1, |sig| {
        matches!(
            sig,
            SyncSignal::Response(AccountResponse::HistoryFailed { .. })
        )
    })
    .await?;
    expire_now.notify_one();
    s.wait_for(1, |sig| matches!(sig, SyncSignal::QueueExpired))
        .await?;
    s.wait_for(2, |sig| matches!(sig, SyncSignal::Registered { .. }))
        .await?;
    s.sup.send(fetch_history())?;
    s.wait_for(1, |sig| {
        matches!(
            sig,
            SyncSignal::Response(AccountResponse::HistoryLoaded { .. })
        )
    })
    .await?;
    let times = lock(&hit_times).clone();
    assert!(times.len() >= 2, "{times:?}");
    assert!(
        times[1].duration_since(times[0]) >= Duration::from_millis(400),
        "pause did not survive QueueExpired: {:?}",
        times[1].duration_since(times[0])
    );
    s.stop().await
}
