//! End to end against `zmock`: going invisible and setting a status.

use std::error::Error;
use std::sync::Arc;
use std::time::{Duration, Instant};

use app::AppHost;
use rune::{Env, Runtime};
use zmock::{FEATURE_LEVEL_13_5, Fault, MockConfig, MockServer};
use zmodel::{AccountState, ConnectionState, OwnUpdateState};
use zplatform::MemorySecretStore;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const EMAIL: &str = "status@zune.test";
const API_KEY: &str = "P1statusKEYq1w2e3r4t5y6u7i8o9p0a";
const SETTINGS: &str = "/api/v1/settings";
const TRIGGER: &str = "/own-status";

/// A window signed in to a mock server.
struct Bench {
    ui: Runtime<AppHost>,
    _data: tempfile::TempDir,
    server: MockServer,
    me: u64,
    /// Last, so the server stops inside its runtime.
    _rt: tokio::runtime::Runtime,
}

impl Bench {
    fn new() -> TestResult<Self> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let mut config = MockConfig::new(FEATURE_LEVEL_13_5);
        config.username = EMAIL.to_owned();
        config.api_key = API_KEY.to_owned();
        config.poll_wait = Duration::from_millis(500);
        let me = config.user_id;
        let server = rt.block_on(MockServer::spawn(config))?;
        let data = tempfile::tempdir()?;
        let secrets = Arc::new(MemorySecretStore::new());
        let mut host = AppHost::new_offline(data.path().join("piluz"), secrets);
        host.start_runtime(Some(Arc::new(|| {})));
        let login = &mut host.view.login;
        login.realm_url.replace_text(server.url().to_string());
        login.email.replace_text(EMAIL);
        login.api_key.replace_text(API_KEY);
        let submission = login.submission().ok_or("incomplete form")?;
        host.view.push_intent(zui::HostIntent::Login(submission));
        let mut bench = Self {
            ui: Runtime::new(host, app::view, (1000.0, 1000.0), Env::new(true, 1.0)),
            _data: data,
            server,
            me,
            _rt: rt,
        };
        // The sign-in registers too. The registration that follows would end the wait for the
        // first change, and with it the report of a refusal.
        bench.wait_for("the supervisor's queue", |host| {
            host.app_state.active().is_some_and(|a| {
                a.connection == ConnectionState::Connected && host.last_queue_id(&a.id).is_some()
            })
        })?;
        Ok(bench)
    }

    fn draw(&mut self) {
        for _ in 0..6 {
            self.ui.settle_all();
            self.ui.frame(1.0 / 60.0);
        }
    }

    fn click(&mut self, key: &str) {
        self.ui.click(key.trim_start_matches('/'));
        self.draw();
    }

    /// Polls until the active Account is `done`.
    fn wait(&mut self, what: &str, done: impl Fn(&AccountState) -> bool) -> TestResult {
        self.wait_for(what, |host| host.app_state.active().is_some_and(&done))
    }

    fn wait_for(&mut self, what: &str, done: impl Fn(&AppHost) -> bool) -> TestResult {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            self.ui.update(|host, _| {
                host.poll_once();
            });
            if done(&self.ui.state) {
                self.draw();
                return Ok(());
            }
            if Instant::now() > deadline {
                return Err(format!("timed out waiting for {what}").into());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn element(&self, suffix: &str) -> Option<rune::ElementInfo> {
        let mut elements = self.ui.elements().into_iter();
        elements.find(|e| !e.exiting && e.path.ends_with(suffix))
    }

    fn label(&self, suffix: &str) -> String {
        self.element(suffix)
            .and_then(|e| e.label)
            .unwrap_or_default()
    }
}

#[test]
fn a_user_goes_invisible_and_back() -> TestResult {
    let mut b = Bench::new()?;
    assert!(
        b.label(TRIGGER).ends_with(", Online"),
        "{}",
        b.label(TRIGGER)
    );
    b.click(TRIGGER);
    b.server.push_fault_for(SETTINGS, Fault::Status(500));
    b.click("go-invisible");
    b.wait("the refusal", |a| {
        matches!(a.presence_update, OwnUpdateState::Failed(_))
    })?;
    assert!(b.server.user_presence_enabled());
    assert!(b.label(TRIGGER).ends_with(", Online"));
    let error = b.element("settings-availability/error");
    let error = error.and_then(|e| e.text).unwrap_or_default();
    assert!(error.contains("500"), "{error}");

    b.click("go-invisible");
    b.wait("the user to hide", |a| !a.user_presence_enabled)?;
    assert!(!b.server.user_presence_enabled());
    assert!(b.label(TRIGGER).ends_with(", Invisible"));

    b.click("show-online");
    b.wait("the user to show", |a| a.user_presence_enabled)?;
    assert!(b.server.user_presence_enabled());
    Ok(())
}

#[test]
fn a_status_is_set_and_cleared_here_and_elsewhere() -> TestResult {
    let mut b = Bench::new()?;
    b.click(TRIGGER);
    b.click("status-commuting");
    b.click("status-save");
    b.wait("the status", |a| a.own_status.text == "Commuting")?;
    let saved = b.server.user_status(b.me);
    assert_eq!(
        (saved.status_text.as_str(), saved.emoji_name.as_str()),
        ("Commuting", "bus")
    );
    assert_eq!(saved.emoji_code, "1f68c");
    assert!(b.label(TRIGGER).ends_with("Commuting"));

    // Another client changes it.
    let elsewhere = zapi::UserStatusDto {
        status_text: "from my phone".to_owned(),
        ..zapi::UserStatusDto::default()
    };
    b.server.set_user_status(b.me, elsewhere);
    b.wait("the other status", |a| {
        a.own_status.text == "from my phone" && a.own_status.emoji.is_none()
    })?;

    b.click("status-clear");
    b.wait("no status", |a| a.own_status.is_empty())?;
    assert_eq!(b.server.user_status(b.me), zapi::UserStatusDto::default());
    Ok(())
}
