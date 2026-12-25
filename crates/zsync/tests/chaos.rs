//! `AccountSupervisor` under hostile servers: reordered and repeated events, mixed fault
//! storms, a long outage with queue expiry, and a seeded random storm.
//!
//! `tokio::time::pause()` needs Tokio's `test-util` feature, which this crate does not
//! enable, so the outage runs in real time on a scaled clock (1 ms per second of the default
//! config) and a separate pure test sums `backoff_delay` over 600 s of failures.

use std::collections::HashSet;
use std::error::Error;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use zapi::{GetMessagesQuery, NarrowTerm, RegisterRequest, ZulipClient, ZulipEvent};
use zmock::{FEATURE_LEVEL_13_5, Fault, MockConfig, MockServer};
use zmodel::{AccountId, ChannelId, ConversationKey};
use zsync::{
    AccountSupervisor, ConnectionState, SyncCommand, SyncConfig, SyncSignal, backoff_delay,
};

type TestResult = Result<(), Box<dyn Error>>;

const CHANNEL: u64 = 5;
const FRIEND: u64 = 11;
/// Upper bound for any single wait.
const WAIT: Duration = Duration::from_secs(20);

fn account() -> AccountId {
    AccountId("acct-chaos".to_owned())
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Drains the signal channel in the background so tests can inspect the full history.
struct Recorder {
    signals: Arc<Mutex<Vec<SyncSignal>>>,
    foreign: Arc<Mutex<usize>>,
    task: JoinHandle<()>,
}

impl Recorder {
    fn spawn(mut rx: mpsc::UnboundedReceiver<(AccountId, SyncSignal)>) -> Self {
        let signals = Arc::new(Mutex::new(Vec::new()));
        let foreign = Arc::new(Mutex::new(0));
        let (sink, foreign_sink) = (signals.clone(), foreign.clone());
        let task = tokio::spawn(async move {
            while let Some((acct, signal)) = rx.recv().await {
                if acct == account() {
                    lock(&sink).push(signal);
                } else {
                    *lock(&foreign_sink) += 1;
                }
            }
        });
        Self {
            signals,
            foreign,
            task,
        }
    }

    fn snapshot(&self) -> Vec<SyncSignal> {
        lock(&self.signals).clone()
    }

    /// Polls the history until `pick` returns `Some`, failing after `timeout`.
    async fn wait_until<T>(
        &self,
        what: &str,
        timeout: Duration,
        mut pick: impl FnMut(&[SyncSignal]) -> Option<T>,
    ) -> Result<T, Box<dyn Error>> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(found) = pick(&self.snapshot()) {
                return Ok(found);
            }
            if Instant::now() >= deadline {
                return Err(format!("timed out waiting for {what}").into());
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    async fn finish(self) -> TestResult {
        // The supervisor has stopped, so its sender is gone and the drain task ends.
        tokio::time::timeout(Duration::from_secs(5), self.task).await??;
        assert_eq!(
            *lock(&self.foreign),
            0,
            "signals tagged with another account"
        );
        Ok(())
    }
}

fn registrations(signals: &[SyncSignal]) -> Vec<&zapi::RegisterResponse> {
    signals
        .iter()
        .filter_map(|s| match s {
            SyncSignal::Registered { response, .. } => Some(&**response),
            _ => None,
        })
        .collect()
}

fn count(signals: &[SyncSignal], pred: impl Fn(&SyncSignal) -> bool) -> usize {
    signals.iter().filter(|s| pred(s)).count()
}

/// `(event id, message id)` of every `message` event, in emission order.
fn message_events(signals: &[SyncSignal]) -> Vec<(i64, u64)> {
    signals
        .iter()
        .filter_map(|s| match s {
            SyncSignal::Event(e) => match &e.event {
                ZulipEvent::Message { message, .. } => Some((e.id, message.id)),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

fn backoffs(signals: &[SyncSignal]) -> Vec<(u32, u64)> {
    signals
        .iter()
        .filter_map(|s| match s {
            SyncSignal::ConnectionState(ConnectionState::Backoff {
                attempt,
                retry_in_ms,
            }) => Some((*attempt, *retry_in_ms)),
            _ => None,
        })
        .collect()
}

fn is_connected(s: &SyncSignal) -> bool {
    matches!(s, SyncSignal::ConnectionState(ConnectionState::Connected))
}

async fn start(
    mock: MockConfig,
    sync: SyncConfig,
) -> Result<(MockServer, AccountSupervisor, Recorder), Box<dyn Error>> {
    let server = MockServer::spawn(mock).await?;
    let client = ZulipClient::new(server.credentials())?;
    let (tx, rx) = mpsc::unbounded_channel();
    let sup = AccountSupervisor::spawn(account(), client, RegisterRequest::default(), sync, tx);
    Ok((server, sup, Recorder::spawn(rx)))
}

fn fast_sync(min_ms: u64, max_ms: u64) -> SyncConfig {
    SyncConfig {
        min_backoff: Duration::from_millis(min_ms),
        max_backoff: Duration::from_millis(max_ms),
        ..SyncConfig::default()
    }
}

/// Waits for the first `Registered` and the `Connected` after it.
async fn connected(rec: &Recorder) -> Result<zapi::RegisterResponse, Box<dyn Error>> {
    rec.wait_until("first registration", WAIT, |s| {
        let reg = registrations(s).first().copied().cloned()?;
        s.iter().any(is_connected).then_some(reg)
    })
    .await
}

fn post(s: &MockServer, n: usize) -> u64 {
    s.post_as(
        FRIEND,
        "Mock Friend",
        CHANNEL,
        "chaos",
        &format!("<p>message {n}</p>"),
        &[],
    )
}

/// Asserts event ids rise strictly and message ids never repeat.
fn assert_monotonic_unique(events: &[(i64, u64)]) {
    for pair in events.windows(2) {
        assert!(pair[0].0 < pair[1].0, "event ids not ascending: {events:?}");
    }
    let unique: HashSet<u64> = events.iter().map(|(_, m)| *m).collect();
    assert_eq!(unique.len(), events.len(), "duplicate messages: {events:?}");
}

#[tokio::test]
async fn reversed_batch_is_emitted_in_ascending_order() -> TestResult {
    let mut mock = MockConfig::new(FEATURE_LEVEL_13_5);
    mock.poll_wait = Duration::from_secs(5);
    let (s, sup, rec) = start(mock, fast_sync(20, 100)).await?;
    connected(&rec).await?;

    // Hold the supervisor off while four messages queue up, so one response carries them all.
    s.set_blackout(Some(Fault::Status(503)));
    rec.wait_until("backoff", WAIT, |sig| {
        (!backoffs(sig).is_empty()).then_some(())
    })
    .await?;
    let posted: Vec<u64> = (0..4).map(|n| post(&s, n)).collect();
    s.push_fault(Fault::OutOfOrderEvents);
    s.set_blackout(None);

    let events = rec
        .wait_until("four events", WAIT, |sig| {
            let ev = message_events(sig);
            (ev.len() >= 4).then_some(ev)
        })
        .await?;
    assert_eq!(s.pending_faults(), 0, "the reversed response was served");
    assert_eq!(
        events.iter().map(|(e, _)| *e).collect::<Vec<_>>(),
        [0, 1, 2, 3]
    );
    assert_eq!(events.iter().map(|(_, m)| *m).collect::<Vec<_>>(), posted);

    tokio::time::timeout(WAIT, sup.shutdown()).await?;
    rec.finish().await?;
    s.shutdown().await;
    Ok(())
}

/// A hand-written events server that repeats and reorders ids, which `zmock` never does.
struct Scripted {
    batches: Vec<Vec<i64>>,
    polls: usize,
    seen_last_event_ids: Vec<i64>,
}

fn message_event_json(event_id: i64) -> String {
    format!(
        r#"{{"id":{event_id},"type":"message","flags":[],"message":{{"id":{},"sender_id":11,
        "type":"stream","stream_id":5,"subject":"dup","display_recipient":"general",
        "content":"<p>x</p>","timestamp":1700000000}}}}"#,
        1000 + event_id
    )
}

/// Reads one request and returns `(method, target)`; the body is read and dropped.
async fn read_request(stream: &mut TcpStream) -> std::io::Result<(String, String)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 2048];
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
    let mut parts = head.lines().next().unwrap_or_default().split(' ');
    let method = parts.next().unwrap_or_default().to_owned();
    let target = parts.next().unwrap_or_default().to_owned();
    Ok((method, target))
}

fn query_param(target: &str, name: &str) -> Option<String> {
    let query = target.split_once('?')?.1;
    query
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.to_owned())
}

async fn serve_scripted(mut stream: TcpStream, script: Arc<Mutex<Scripted>>) {
    let Ok((method, target)) = read_request(&mut stream).await else {
        return;
    };
    let path = target.split('?').next().unwrap_or_default();
    let body = match (method.as_str(), path) {
        ("POST", "/api/v1/register") => r#"{"result":"success","msg":"","queue_id":"dup-q",
            "last_event_id":-1,"zulip_feature_level":517,"zulip_version":"13.5",
            "event_queue_longpoll_timeout_seconds":90}"#
            .to_owned(),
        ("GET", "/api/v1/events") => {
            let batch = {
                let mut st = lock(&script);
                let last = query_param(&target, "last_event_id")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(i64::MIN);
                st.seen_last_event_ids.push(last);
                let batch = st.batches.get(st.polls).cloned();
                st.polls += 1;
                batch
            };
            match batch {
                Some(ids) => {
                    let events: Vec<String> = ids
                        .iter()
                        .map(|id| {
                            if *id == 6 {
                                r#"{"id":6,"type":"heartbeat"}"#.to_owned()
                            } else {
                                message_event_json(*id)
                            }
                        })
                        .collect();
                    format!(
                        r#"{{"result":"success","msg":"","events":[{}]}}"#,
                        events.join(",")
                    )
                }
                None => {
                    // Script finished: behave like an idle long-poll.
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    r#"{"result":"success","msg":"","events":[]}"#.to_owned()
                }
            }
        }
        _ => r#"{"result":"success","msg":""}"#.to_owned(),
    };
    let resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes()).await;
}

async fn spawn_scripted(
    batches: Vec<Vec<i64>>,
) -> Result<(SocketAddr, Arc<Mutex<Scripted>>, JoinHandle<()>), Box<dyn Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let script = Arc::new(Mutex::new(Scripted {
        batches,
        polls: 0,
        seen_last_event_ids: Vec::new(),
    }));
    let shared = script.clone();
    let task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(serve_scripted(stream, shared.clone()));
        }
    });
    Ok((addr, script, task))
}

#[tokio::test]
async fn repeated_and_replayed_event_ids_are_emitted_once() -> TestResult {
    let (addr, script, server_task) = spawn_scripted(vec![
        vec![0, 1, 1, 2],
        // The server replays ids the client already acknowledged.
        vec![1, 2, 3],
        // Repeats and reordering inside one response.
        vec![3, 5, 4, 5],
        // A heartbeat, then a stale id after it.
        vec![6, 2],
    ])
    .await?;
    let client = ZulipClient::new(zapi::Credentials {
        realm_url: format!("http://{addr}/").parse()?,
        username: "tester@zune.test".to_owned(),
        api_key: zapi::SecretString::new("scripted-key"),
    })?;
    let (tx, rx) = mpsc::unbounded_channel();
    let sup = AccountSupervisor::spawn(
        account(),
        client,
        RegisterRequest::default(),
        fast_sync(20, 100),
        tx,
    );
    let rec = Recorder::spawn(rx);
    let signals = rec
        .wait_until("script to finish", WAIT, |sig| {
            let done = lock(&script).polls >= 5 && message_events(sig).len() >= 6;
            done.then(|| sig.to_vec())
        })
        .await?;
    let events = message_events(&signals);
    assert_eq!(
        events,
        [0, 1, 2, 3, 4, 5].map(|id| (id, 1000 + id as u64)).to_vec()
    );
    assert_eq!(count(&signals, |s| matches!(s, SyncSignal::Event(_))), 6);
    // The cursor the supervisor sends only moves forward, past the heartbeat too.
    let cursors = lock(&script).seen_last_event_ids.clone();
    assert_eq!(cursors[..5], [-1, 2, 3, 5, 6]);
    assert!(cursors.windows(2).all(|w| w[0] <= w[1]), "{cursors:?}");

    tokio::time::timeout(WAIT, sup.shutdown()).await?;
    rec.finish().await?;
    server_task.abort();
    Ok(())
}

#[tokio::test]
async fn fifty_messages_survive_a_mixed_fault_storm() -> TestResult {
    let mut mock = MockConfig::new(FEATURE_LEVEL_13_5);
    // Short long-polls so empty responses are part of the mix.
    mock.poll_wait = Duration::from_millis(300);
    let sync = fast_sync(20, 100);
    let (s, sup, rec) = start(mock, sync).await?;
    let reg = connected(&rec).await?;

    let storm = [
        Fault::DropConnection,
        Fault::Status(500),
        Fault::Status(502),
        Fault::Status(503),
        Fault::RateLimit {
            retry_after_secs: 0,
        },
        Fault::RateLimit {
            retry_after_secs: 1,
        },
        Fault::Delay(Duration::from_millis(150)),
    ];
    let mut posted = Vec::new();
    let (mut history_asks, mut topic_asks) = (0, 0);
    for n in 0..50 {
        if n % 2 == 0 {
            s.push_fault_for("/api/v1/events", storm[(n / 2) % storm.len()].clone());
        }
        if n % 5 == 0 {
            // Heartbeats take event ids but are never emitted. This crate has no serde_json,
            // so the event is built by emptying a zmock message object.
            let mut heartbeat = zmock::channel_message(0, 0, "", "", "");
            if let Some(obj) = heartbeat.as_object_mut() {
                obj.clear();
                obj.insert("type".to_owned(), "heartbeat".into());
            }
            s.enqueue_events(&reg.queue_id, vec![heartbeat])?;
        }
        if n % 7 == 0 {
            if n % 14 == 0 {
                // A slow fetch must not hold up events.
                s.push_fault_for("/api/v1/messages", Fault::Delay(Duration::from_millis(200)));
            }
            sup.send(SyncCommand::FetchHistory {
                conversation: ConversationKey::channel_topic(ChannelId(CHANNEL), "chaos"),
                query: GetMessagesQuery::newest(vec![NarrowTerm::channel(CHANNEL)], 50),
            })?;
            sup.send(SyncCommand::FetchChannelTopics {
                channel_id: ChannelId(CHANNEL),
                allow_empty_topic_name: true,
            })?;
            history_asks += 1;
            topic_asks += 1;
        }
        posted.push(post(&s, n));
        tokio::time::sleep(Duration::from_millis((n % 3) as u64 * 15)).await;
    }

    let events = rec
        .wait_until("fifty messages", Duration::from_secs(30), |sig| {
            let ev = message_events(sig);
            (ev.len() >= 50).then_some(ev)
        })
        .await?;
    assert_eq!(events.iter().map(|(_, m)| *m).collect::<Vec<_>>(), posted);
    assert_monotonic_unique(&events);
    rec.wait_until("every fault to be served", WAIT, |_| {
        (s.pending_faults() == 0).then_some(())
    })
    .await?;
    let signals = rec
        .wait_until("fetch results", WAIT, |sig| {
            let h = count(sig, |s| matches!(s, SyncSignal::HistoryLoaded { .. }));
            let t = count(sig, |s| matches!(s, SyncSignal::TopicsLoaded { .. }));
            (h == history_asks && t == topic_asks).then(|| sig.to_vec())
        })
        .await?;

    assert_eq!(
        count(&signals, |s| matches!(s, SyncSignal::QueueExpired)),
        0
    );
    assert_eq!(registrations(&signals).len(), 1);
    let waits = backoffs(&signals);
    assert!(!waits.is_empty(), "the storm caused no backoff");
    let floor_ms = sync.min_backoff.as_millis() as u64;
    let cap_ms = sync.max_backoff.as_millis() as u64;
    for (_, ms) in &waits {
        // Jitter scales the exponential delay into [50%, 100%]; Retry-After is not jittered.
        assert!(
            *ms >= floor_ms / 2 && *ms <= cap_ms,
            "backoff {ms} ms outside bounds"
        );
    }
    // `Retry-After: 0` waits exactly min_backoff and `Retry-After: 1` is capped.
    assert!(waits.iter().any(|(_, ms)| *ms == floor_ms), "{waits:?}");
    assert!(waits.iter().any(|(_, ms)| *ms == cap_ms), "{waits:?}");

    tokio::time::timeout(WAIT, sup.shutdown()).await?;
    rec.finish().await?;
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn retry_after_zero_waits_min_backoff() -> TestResult {
    let mut mock = MockConfig::new(FEATURE_LEVEL_13_5);
    mock.poll_wait = Duration::from_millis(200);
    let (s, sup, rec) = start(mock, fast_sync(80, 400)).await?;
    s.push_fault_for(
        "/api/v1/events",
        Fault::RateLimit {
            retry_after_secs: 0,
        },
    );
    connected(&rec).await?;
    let waits = rec
        .wait_until("backoff", WAIT, |sig| {
            let w = backoffs(sig);
            (!w.is_empty()).then_some(w)
        })
        .await?;
    assert_eq!(waits[0], (1, 80));
    // The loop recovers and keeps receiving.
    let id = post(&s, 0);
    rec.wait_until("message", WAIT, |sig| {
        message_events(sig)
            .iter()
            .any(|(_, m)| *m == id)
            .then_some(())
    })
    .await?;
    tokio::time::timeout(WAIT, sup.shutdown()).await?;
    rec.finish().await?;
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn queue_expiry_drops_stale_fetches() -> TestResult {
    let mut mock = MockConfig::new(FEATURE_LEVEL_13_5);
    mock.poll_wait = Duration::from_secs(5);
    let (s, sup, rec) = start(mock, fast_sync(20, 100)).await?;
    connected(&rec).await?;
    s.push_fault_for("/api/v1/messages", Fault::Delay(Duration::from_millis(600)));
    let requests_before = s.request_count();
    sup.send(SyncCommand::FetchHistory {
        conversation: ConversationKey::channel_topic(ChannelId(CHANNEL), "chaos"),
        query: GetMessagesQuery::newest(vec![], 10),
    })?;
    // Expire only once the fetch has reached the server and is sitting in its delay: a new
    // request arrived and it took the delay rule.
    rec.wait_until("the fetch to reach the server", WAIT, |_| {
        (s.request_count() > requests_before && s.pending_faults() == 0).then_some(())
    })
    .await?;
    s.expire_all_queues();
    rec.wait_until("re-registration", WAIT, |sig| {
        (registrations(sig).len() == 2).then_some(())
    })
    .await?;
    // Well past the delayed answer: the aborted fetch reports nothing.
    tokio::time::sleep(Duration::from_millis(900)).await;
    let signals = rec.snapshot();
    assert_eq!(
        count(&signals, |s| matches!(s, SyncSignal::HistoryLoaded { .. })),
        0
    );
    let expired_at = signals
        .iter()
        .position(|s| matches!(s, SyncSignal::QueueExpired))
        .ok_or("no QueueExpired")?;
    assert!(matches!(
        signals[expired_at + 1..]
            .iter()
            .find(|s| !matches!(s, SyncSignal::ConnectionState(_))),
        Some(SyncSignal::Registered { .. })
    ));
    tokio::time::timeout(WAIT, sup.shutdown()).await?;
    rec.finish().await?;
    s.shutdown().await;
    Ok(())
}

/// The default config (1 s to 60 s) under 600 s of continuous failure: every delay stays
/// within bounds, the attempt count is finite and small, and nothing overflows.
#[test]
fn ten_minutes_of_failures_stay_bounded_at_max_backoff() {
    let config = SyncConfig::default();
    let outage = Duration::from_secs(600);
    let mut rng = XorShift(0x0bad_cafe_f00d_0001);
    let mut jitter_runs = vec![("low", vec![0.0]), ("high", vec![0.999_999])];
    jitter_runs.push(("random", (0..64).map(|_| rng.unit()).collect()));
    for (name, units) in jitter_runs {
        let mut elapsed = Duration::ZERO;
        let mut attempt: u32 = 0;
        while elapsed < outage {
            attempt = attempt.saturating_add(1);
            let unit = units[attempt as usize % units.len()];
            let delay = backoff_delay(attempt, &config, unit);
            assert!(
                delay <= config.max_backoff,
                "{name}: {delay:?} at {attempt}"
            );
            assert!(
                delay >= config.min_backoff / 2,
                "{name}: {delay:?} at {attempt}"
            );
            if attempt >= 7 {
                // Past 2^6 s the base is pinned at max_backoff; only jitter varies.
                assert!(
                    delay >= config.max_backoff / 2,
                    "{name}: {delay:?} at {attempt}"
                );
            }
            elapsed += delay;
            assert!(attempt < 1_000, "{name}: no progress");
        }
        match name {
            // 0.5 + 1 + 2 + 4 + 8 + 16 s, then 30 s each until 600 s: 6 + 19 attempts.
            "low" => assert_eq!(attempt, 25),
            // 1 + 2 + 4 + 8 + 16 + 32 s, then 60 s each: 6 + 9 attempts.
            "high" => assert_eq!(attempt, 15),
            _ => assert!((15..=25).contains(&attempt), "{name}: {attempt}"),
        }
    }
    // Days of failure: the attempt counter saturates and the delay stays pinned.
    for attempt in [32, 1_000, u32::MAX - 1, u32::MAX] {
        let delay = backoff_delay(attempt, &config, 0.999_999_9);
        assert!(delay <= config.max_backoff, "{delay:?} at {attempt}");
        assert!(
            delay > config.max_backoff.mul_f64(0.99),
            "{delay:?} at {attempt}"
        );
    }
}

/// A 600 s outage at 1 ms per second: min 1 ms, max 60 ms, 600 ms of blackout, during which
/// the server also drops every queue. Recovery must re-register and resume without gaps.
#[tokio::test]
async fn ten_minute_outage_with_queue_expiry_recovers_cleanly() -> TestResult {
    let started = Instant::now();
    tokio::time::timeout(Duration::from_secs(40), outage_scenario()).await??;
    assert!(started.elapsed() < Duration::from_secs(30));
    Ok(())
}

async fn outage_scenario() -> TestResult {
    let mut mock = MockConfig::new(FEATURE_LEVEL_13_5);
    mock.poll_wait = Duration::from_secs(5);
    let sync = fast_sync(1, 60);
    let (s, sup, rec) = start(mock, sync).await?;
    let first = connected(&rec).await?;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let before: Vec<u64> = (0..3).map(|n| post(&s, n)).collect();
    rec.wait_until("pre-outage messages", WAIT, |sig| {
        (message_events(sig).len() == 3).then_some(())
    })
    .await?;

    // The long-poll is waiting (poll_wait is 5 s); the outage must end it at once.
    let outage_start = Instant::now();
    let mark = rec.snapshot().len();
    s.set_blackout(Some(Fault::DropConnection));
    rec.wait_until("first backoff", Duration::from_secs(2), |sig| {
        (!backoffs(&sig[mark..]).is_empty()).then_some(())
    })
    .await?;
    assert!(outage_start.elapsed() < Duration::from_secs(1));

    tokio::time::sleep(Duration::from_millis(300)).await;
    s.expire_all_queues();
    s.set_blackout(Some(Fault::Status(503)));
    // Posted while the client is cut off and its queue is gone: history, not events.
    let lost: Vec<u64> = (3..5).map(|n| post(&s, n)).collect();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let outage_signals = rec.snapshot()[mark..].to_vec();
    s.set_blackout(None);

    let waits = backoffs(&outage_signals);
    assert!(waits.len() >= 4, "too few retries in the outage: {waits:?}");
    assert!(waits.len() <= 60, "retries not bounded: {}", waits.len());
    let attempts: Vec<u32> = waits.iter().map(|(a, _)| *a).collect();
    assert_eq!(attempts, (1..=waits.len() as u32).collect::<Vec<_>>());
    let cap_ms = sync.max_backoff.as_millis() as u64;
    assert!(waits.iter().all(|(_, ms)| *ms <= cap_ms), "{waits:?}");
    assert_eq!(
        count(&outage_signals, |s| matches!(
            s,
            SyncSignal::Registered { .. }
        )),
        0
    );

    let second = rec
        .wait_until("re-registration", WAIT, |sig| {
            let regs = registrations(sig);
            let reg = regs.get(1).copied().cloned()?;
            let after = sig
                .iter()
                .rposition(|s| matches!(s, SyncSignal::Registered { .. }))?;
            sig[after..].iter().any(is_connected).then_some(reg)
        })
        .await?;
    assert_ne!(second.queue_id, first.queue_id);
    let signals = rec.snapshot();
    let expired_at = signals[mark..]
        .iter()
        .position(|s| matches!(s, SyncSignal::QueueExpired))
        .ok_or("no QueueExpired")?
        + mark;
    let registered_at = signals
        .iter()
        .rposition(|s| matches!(s, SyncSignal::Registered { .. }))
        .ok_or("no Registered")?;
    assert!(expired_at < registered_at);
    assert_eq!(
        count(&signals, |s| matches!(s, SyncSignal::QueueExpired)),
        1
    );

    let after: Vec<u64> = (5..10).map(|n| post(&s, n)).collect();
    let events = rec
        .wait_until("post-recovery messages", WAIT, |sig| {
            let ev = message_events(&sig[registered_at..]);
            (ev.len() >= after.len()).then_some(ev)
        })
        .await?;
    assert_eq!(events.iter().map(|(_, m)| *m).collect::<Vec<_>>(), after);
    let first_id = second.last_event_id + 1;
    assert_eq!(
        events.iter().map(|(e, _)| *e).collect::<Vec<_>>(),
        (first_id..first_id + after.len() as i64).collect::<Vec<_>>()
    );
    let all = message_events(&rec.snapshot());
    let delivered: Vec<u64> = all.iter().map(|(_, m)| *m).collect();
    assert_eq!(delivered, [before, after].concat());
    assert!(lost.iter().all(|id| !delivered.contains(id)));

    tokio::time::timeout(Duration::from_secs(5), sup.shutdown()).await?;
    rec.finish().await?;
    s.shutdown().await;
    Ok(())
}

/// xorshift64 for reproducible chaos.
struct XorShift(u64);

impl XorShift {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn random_fault(rng: &mut XorShift) -> Fault {
    match rng.below(9) {
        0 => Fault::DropConnection,
        1 => Fault::Status(500),
        2 => Fault::Status(502),
        3 => Fault::Status(503),
        4 => Fault::RateLimit {
            retry_after_secs: 0,
        },
        5 => Fault::RateLimit {
            retry_after_secs: 1,
        },
        6 => Fault::Delay(Duration::from_millis(10 + rng.below(50))),
        7 => Fault::OutOfOrderEvents,
        _ => Fault::BadEventQueueId,
    }
}

/// Checks the whole signal history: within each queue generation, event ids run without a
/// gap from `last_event_id + 1`; no event arrives between `QueueExpired` and the next
/// `Registered`; no message is emitted twice anywhere. Returns the generation count.
fn check_generations(signals: &[SyncSignal]) -> Result<usize, String> {
    let mut generations = 0;
    let mut next_id: Option<i64> = None;
    let mut awaiting_register = false;
    let mut seen = HashSet::new();
    for signal in signals {
        match signal {
            SyncSignal::Registered { response: reg, .. } => {
                generations += 1;
                next_id = Some(reg.last_event_id + 1);
                awaiting_register = false;
            }
            SyncSignal::QueueExpired => awaiting_register = true,
            SyncSignal::Event(e) => {
                if awaiting_register {
                    return Err(format!("event {} between expiry and re-registration", e.id));
                }
                let expected = next_id.ok_or("event before registration")?;
                if e.id != expected {
                    return Err(format!(
                        "generation {generations}: expected event {expected}, got {}",
                        e.id
                    ));
                }
                next_id = Some(expected + 1);
                if let ZulipEvent::Message { message, .. } = &e.event
                    && !seen.insert(message.id)
                {
                    return Err(format!("message {} emitted twice", message.id));
                }
            }
            _ => {}
        }
    }
    Ok(generations)
}

#[tokio::test]
async fn seeded_random_chaos_loses_nothing_within_a_queue() -> TestResult {
    let started = Instant::now();
    tokio::time::timeout(Duration::from_secs(60), random_chaos()).await??;
    assert!(started.elapsed() < Duration::from_secs(45));
    Ok(())
}

async fn random_chaos() -> TestResult {
    let mut rng = XorShift(0x5eed_c4a0_5000_0001);
    let mut mock = MockConfig::new(FEATURE_LEVEL_13_5);
    mock.poll_wait = Duration::from_millis(200);
    let (s, sup, rec) = start(mock, fast_sync(5, 40)).await?;
    connected(&rec).await?;

    let mut faults = 0;
    let mut forced_expiries = 0;
    let mut posted = Vec::new();
    for n in 0..240usize {
        if n % 10 == 5 || rng.below(100) < 5 {
            let fault = random_fault(&mut rng);
            forced_expiries += usize::from(fault == Fault::BadEventQueueId);
            s.push_fault_for("/api/v1/events", fault);
            faults += 1;
        }
        if [40, 100, 160, 220].contains(&n) {
            s.push_fault_for("/api/v1/events", Fault::BadEventQueueId);
            forced_expiries += 1;
            faults += 1;
        }
        if [70, 190].contains(&n) {
            s.expire_all_queues();
            faults += 1;
        }
        if [130, 200].contains(&n) {
            s.push_fault_for("/api/v1/register", Fault::Status(503));
            s.push_fault_for("/api/v1/register", Fault::DropConnection);
            faults += 2;
        }
        // Mostly new messages, with other event kinds mixed in.
        match rng.below(10) {
            0 if !posted.is_empty() => {
                let id = posted[rng.below(posted.len() as u64) as usize];
                s.edit_message(id, "<p>edited</p>", 1_700_001_000 + n as i64);
            }
            1 if !posted.is_empty() => {
                let id = posted[rng.below(posted.len() as u64) as usize];
                s.add_reaction_as(id, FRIEND, "tada", "1f389", "unicode_emoji");
            }
            2 => s.send_typing_as(FRIEND, CHANNEL, "chaos", n % 2 == 0),
            3 => posted.push(s.post_dm_as(FRIEND, "Mock Friend", &[10], "<p>dm</p>", &[])),
            _ => posted.push(post(&s, n)),
        }
        if rng.below(4) == 0 {
            tokio::time::sleep(Duration::from_millis(rng.below(12))).await;
        }
    }
    assert!(faults >= 20, "only {faults} faults");
    assert!(forced_expiries >= 4);

    // Keep posting until no fault is left and a sentinel gets through: from then on the
    // supervisor sits on a stable queue. Posting also serves a trailing `OutOfOrderEvents`,
    // which waits for a non-empty response.
    let settle_by = Instant::now() + Duration::from_secs(30);
    let mut nudge = 1_000;
    let generation = loop {
        if Instant::now() >= settle_by {
            return Err(format!("{} faults still pending", s.pending_faults()).into());
        }
        let quiet = s.pending_faults() == 0;
        let id = post(&s, nudge);
        nudge += 1;
        let delivered = rec
            .wait_until("sentinel", Duration::from_millis(500), |sig| {
                message_events(sig)
                    .iter()
                    .any(|(_, m)| *m == id)
                    .then_some(())
            })
            .await
            .is_ok();
        if quiet && delivered {
            break registrations(&rec.snapshot()).len();
        }
    };
    let finale: Vec<u64> = (0..20).map(|n| post(&s, 2_000 + n)).collect();
    let signals = rec
        .wait_until("final messages", WAIT, |sig| {
            let ev = message_events(sig);
            finale
                .iter()
                .all(|id| ev.iter().any(|(_, m)| m == id))
                .then(|| sig.to_vec())
        })
        .await?;

    let generations = check_generations(&signals)?;
    assert_eq!(
        generations, generation,
        "re-registered after the storm ended"
    );
    let expiries = count(&signals, |s| matches!(s, SyncSignal::QueueExpired));
    assert!(
        expiries >= forced_expiries,
        "{expiries} < {forced_expiries}"
    );
    assert_eq!(
        generations,
        expiries + 1,
        "every expiry re-registered exactly once"
    );
    let events = message_events(&signals);
    let tail: Vec<u64> = events[events.len() - finale.len()..]
        .iter()
        .map(|(_, m)| *m)
        .collect();
    assert_eq!(tail, finale);
    let last_queue = registrations(&signals)
        .last()
        .map(|r| r.queue_id.clone())
        .ok_or("no registration")?;

    s.clear_faults();
    let stop = Instant::now();
    tokio::time::timeout(Duration::from_secs(5), sup.shutdown()).await?;
    assert!(stop.elapsed() < Duration::from_secs(5));
    rec.finish().await?;
    assert!(
        !s.live_queues().contains(&last_queue),
        "shutdown deletes the live queue"
    );
    s.shutdown().await;
    Ok(())
}
