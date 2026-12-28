//! Shared supervisor harnesses for `zsync` integration tests.

#![allow(dead_code)]

use std::error::Error;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use zapi::{RegisterRequest, ZulipClient};
use zmock::{FEATURE_LEVEL_13_5, MockConfig, MockServer};
use zmodel::AccountId;
use zsync::{AccountSupervisor, ConnectionState, SyncConfig, SyncSignal};

pub type TestResult = Result<(), Box<dyn Error>>;

/// Upper bound for any single wait.
pub const WAIT: Duration = Duration::from_secs(20);

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn is_connected(signal: &SyncSignal) -> bool {
    matches!(
        signal,
        SyncSignal::ConnectionState(ConnectionState::Connected)
    )
}

/// Drains the signal channel in the background so tests can inspect the full history.
pub struct Recorder {
    pub signals: Arc<Mutex<Vec<SyncSignal>>>,
    pub foreign: Arc<Mutex<usize>>,
    pub task: JoinHandle<()>,
}

impl Recorder {
    pub fn spawn(
        expected: AccountId,
        mut rx: mpsc::UnboundedReceiver<(AccountId, SyncSignal)>,
        strict: bool,
    ) -> Self {
        let signals = Arc::new(Mutex::new(Vec::new()));
        let foreign = Arc::new(Mutex::new(0));
        let (sink, foreign_sink) = (signals.clone(), foreign.clone());
        let task = tokio::spawn(async move {
            while let Some((acct, signal)) = rx.recv().await {
                if acct == expected {
                    lock(&sink).push(signal);
                } else if strict {
                    assert_eq!(acct, expected, "signal tagged with another account");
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

    pub fn snapshot(&self) -> Vec<SyncSignal> {
        lock(&self.signals).clone()
    }

    /// Polls the history until `pick` returns `Some`, failing after `timeout`.
    pub async fn wait_until_within<T>(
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

    pub async fn wait_until<T>(
        &self,
        what: &str,
        pick: impl FnMut(&[SyncSignal]) -> Option<T>,
    ) -> Result<T, Box<dyn Error>> {
        self.wait_until_within(what, WAIT, pick).await
    }
}

/// Connected mock server, client, supervisor, and background signal recorder.
pub struct MockHarness {
    pub server: MockServer,
    pub client: ZulipClient,
    pub sup: AccountSupervisor,
    pub rec: Recorder,
}

impl MockHarness {
    pub async fn connected(account: AccountId) -> Result<Self, Box<dyn Error>> {
        Self::connected_at(account, FEATURE_LEVEL_13_5).await
    }

    pub async fn connected_at(
        account: AccountId,
        feature_level: u32,
    ) -> Result<Self, Box<dyn Error>> {
        let server = MockServer::spawn(MockConfig::new(feature_level)).await?;
        let client = ZulipClient::new(server.credentials())?;
        let (tx, rx) = mpsc::unbounded_channel();
        let sync = SyncConfig {
            min_backoff: Duration::from_millis(20),
            max_backoff: Duration::from_millis(200),
            ..SyncConfig::default()
        };
        let sup = AccountSupervisor::spawn(
            account.clone(),
            client.clone(),
            RegisterRequest::default(),
            sync,
            tx,
        );
        let rec = Recorder::spawn(account, rx, true);
        rec.wait_until("connected", |s| s.iter().any(is_connected).then_some(()))
            .await?;
        Ok(Self {
            server,
            client,
            sup,
            rec,
        })
    }

    pub async fn finish(self) -> TestResult {
        let Self {
            server,
            client: _,
            sup,
            rec,
        } = self;
        tokio::time::timeout(WAIT, sup.shutdown()).await?;
        tokio::time::timeout(WAIT, rec.task).await??;
        let errors: Vec<String> = lock(&rec.signals)
            .iter()
            .filter_map(|s| match s {
                SyncSignal::Error(e) => Some(e.clone()),
                _ => None,
            })
            .collect();
        assert!(errors.is_empty(), "unexpected sync errors: {errors:?}");
        server.shutdown().await;
        Ok(())
    }
}

/// Pull-based supervisor session over `MockServer`.
pub struct MockSession {
    pub server: MockServer,
    pub sup: AccountSupervisor,
    pub rx: mpsc::UnboundedReceiver<(AccountId, SyncSignal)>,
    pub seen: Vec<SyncSignal>,
}

impl MockSession {
    pub async fn start(
        account: AccountId,
        config: SyncConfig,
        prepare: impl FnOnce(&MockServer),
    ) -> Result<Self, Box<dyn Error>> {
        let mut mock = MockConfig::new(FEATURE_LEVEL_13_5);
        mock.poll_wait = Duration::from_secs(60);
        let server = MockServer::spawn(mock).await?;
        prepare(&server);
        let client = ZulipClient::new(server.credentials())?;
        let (tx, rx) = mpsc::unbounded_channel();
        let sup = AccountSupervisor::spawn(account, client, RegisterRequest::default(), config, tx);
        Ok(Self {
            server,
            sup,
            rx,
            seen: Vec::new(),
        })
    }

    pub async fn wait_for(&mut self, n: usize, pred: impl Fn(&SyncSignal) -> bool) -> TestResult {
        let deadline = tokio::time::Instant::now() + WAIT;
        while self.count(&pred) < n {
            let item = tokio::time::timeout_at(deadline, self.rx.recv())
                .await
                .map_err(|_| format!("timed out; seen {:?}", self.seen))?;
            self.seen.push(item.ok_or("signal channel closed")?.1);
        }
        Ok(())
    }

    pub async fn collect_for(&mut self, time: Duration) -> TestResult {
        let deadline = tokio::time::Instant::now() + time;
        while let Ok(item) = tokio::time::timeout_at(deadline, self.rx.recv()).await {
            self.seen.push(item.ok_or("signal channel closed")?.1);
        }
        Ok(())
    }

    pub fn count(&self, pred: impl Fn(&SyncSignal) -> bool) -> usize {
        self.seen.iter().filter(|s| pred(s)).count()
    }

    pub async fn faults_taken(&self) -> TestResult {
        let deadline = Instant::now() + WAIT;
        while self.server.pending_faults() > 0 {
            if Instant::now() > deadline {
                return Err("faults were not taken".into());
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Ok(())
    }

    pub async fn stop(self) -> TestResult {
        tokio::time::timeout(WAIT, self.sup.shutdown()).await?;
        self.server.shutdown().await;
        Ok(())
    }
}
