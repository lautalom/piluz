//! End to end against `zmock`: changing and removing the profile picture in Settings.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use app::AppHost;
use rune::{Env, Runtime};
use zmock::{FEATURE_LEVEL_13_5, Fault, MockConfig, MockServer};
use zmodel::{AccountState, AvatarError, AvatarUpdateState, ConnectionState};
use zplatform::MemorySecretStore;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const EMAIL: &str = "picture@zune.test";
const API_KEY: &str = "P1pictureKEYq1w2e3r4t5y6u7i8o9p0";
const AVATAR: &str = "/api/v1/users/me/avatar";
const CHANGE: &str = "settings-change-picture";
const REMOVE: &str = "settings-remove-picture";
/// One opaque pixel.
const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0,
    0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

/// A window signed in to a mock server, with Settings open.
struct Bench {
    ui: Runtime<AppHost>,
    data: tempfile::TempDir,
    server: MockServer,
    /// Last, so the server stops inside its runtime.
    _rt: tokio::runtime::Runtime,
}

impl Bench {
    fn new(changes_disabled: bool) -> TestResult<Self> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let mut config = MockConfig::new(FEATURE_LEVEL_13_5);
        config.username = EMAIL.to_owned();
        config.api_key = API_KEY.to_owned();
        config.poll_wait = Duration::from_millis(500);
        config.realm_avatar_changes_disabled = changes_disabled;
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
            data,
            server,
            _rt: rt,
        };
        bench.wait("the first sync", connected_through_the_supervisors_queue)?;
        bench.ui.state.view.open_settings();
        bench.draw();
        Ok(bench)
    }

    fn draw(&mut self) {
        for _ in 0..6 {
            self.ui.settle_all();
            self.ui.frame(1.0 / 60.0);
        }
    }

    fn poll(&mut self) {
        self.ui.update(|host, _| {
            host.poll_once();
        });
    }

    fn wait(&mut self, what: &str, done: impl Fn(&AppHost) -> bool) -> TestResult {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            self.poll();
            if done(&self.ui.state) {
                self.draw();
                return Ok(());
            }
            if Instant::now() > deadline {
                return Err(format!("timed out waiting for {what}: {:?}", self.state()).into());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn state(&self) -> Option<&AvatarUpdateState> {
        let active = self.ui.state.app_state.active();
        active.map(|a| &a.avatar_update_state)
    }

    fn file(&self, name: &str, bytes: &[u8]) -> TestResult<PathBuf> {
        let path = self.data.path().join(name);
        std::fs::write(&path, bytes)?;
        Ok(path)
    }

    /// Presses "Change picture" and picks `path`.
    fn pick(&mut self, path: &Path) -> TestResult {
        self.ui.click(CHANGE);
        self.draw();
        self.ui
            .resolve_file_dialog(Some(path.to_path_buf()))
            .map_err(|_| "no file picker")?;
        self.draw();
        self.poll();
        Ok(())
    }

    /// Waits until the picture is decoded, and returns its URL.
    fn wait_picture(&mut self, old: Option<&str>) -> TestResult<String> {
        self.wait("the picture", |h| {
            picture(h)
                .is_some_and(|url| Some(&*url) != old && h.view.media.contains(&url) && is_idle(h))
        })?;
        Ok(picture(&self.ui.state).ok_or("no picture")?)
    }

    fn has(&self, suffix: &str) -> bool {
        self.text(suffix).is_some()
    }

    fn text(&self, suffix: &str) -> Option<String> {
        let mut elements = self.ui.elements().into_iter();
        let found = elements.find(|e| !e.exiting && e.path.ends_with(suffix));
        found.map(|e| e.text.unwrap_or_default())
    }
}

fn connected_through_the_supervisors_queue(host: &AppHost) -> bool {
    host.app_state.active().is_some_and(|a| {
        a.connection == ConnectionState::Connected && host.last_queue_id(&a.id).is_some()
    })
}

/// The absolute URL of the picture the user uploaded.
fn picture(host: &AppHost) -> Option<String> {
    let profile = host.view.profile.as_ref()?;
    profile
        .avatar_url
        .clone()
        .filter(|_| profile.has_custom_picture)
}

fn is_idle(host: &AppHost) -> bool {
    let idle = |a: &AccountState| a.avatar_update_state == AvatarUpdateState::Idle;
    host.app_state.active().is_some_and(idle)
}

#[test]
fn a_picture_is_uploaded_replaced_and_removed() -> TestResult {
    let mut b = Bench::new(false)?;
    assert!(b.has(CHANGE) && !b.has(REMOVE));
    let path = b.file("holiday.png", PNG)?;

    // The buttons wait for the answer.
    b.server
        .push_fault_for(AVATAR, Fault::Delay(Duration::from_millis(300)));
    b.pick(&path)?;
    assert_eq!(b.state(), Some(&AvatarUpdateState::Updating));
    b.draw();
    assert_eq!(b.text("/note").as_deref(), Some("Updating picture..."));
    b.ui.click(CHANGE);
    b.draw();
    assert!(b.ui.file_dialog().is_none(), "one change at a time");

    let first = b.wait_picture(None)?;
    // The name of the user's file stays on this computer.
    let sent = Some(("avatar.png".to_owned(), PNG.to_vec()));
    assert_eq!(b.server.uploaded_avatar(), sent);
    assert!(b.has(REMOVE) && !b.has("/note"));

    // A new picture has a new URL, so the old pixels are not drawn for it.
    b.pick(&path)?;
    let second = b.wait_picture(Some(&first))?;
    assert_ne!(first, second);
    assert!(!b.ui.state.view.media.contains(&first));

    b.ui.click(REMOVE);
    b.draw();
    b.wait("the reset", |h| picture(h).is_none() && is_idle(h))?;
    assert_eq!(b.server.uploaded_avatar(), None);
    assert!(!b.ui.state.view.media.contains(&second));
    assert!(b.has(CHANGE) && !b.has(REMOVE));
    Ok(())
}

#[test]
fn a_change_made_elsewhere_shows_here() -> TestResult {
    let mut b = Bench::new(false)?;
    let client = zapi::ZulipClient::new(b.server.credentials())?;
    b._rt
        .block_on(client.upload_avatar("avatar.png", PNG.to_vec()))?;
    b.wait_picture(None)?;
    b._rt.block_on(client.delete_avatar())?;
    b.wait("the reset", |h| picture(h).is_none())
}

#[test]
fn files_that_cannot_be_a_picture_are_refused_before_upload() -> TestResult {
    let mut b = Bench::new(false)?;
    let mut big = PNG.to_vec();
    big.resize(5 * 1024 * 1024 + 1, 0);
    let cases = [
        (
            b.file("big.png", &big)?,
            AvatarError::TooLarge,
            "The picture is larger than 5 MiB.",
        ),
        // Its name says PNG, and its content does not.
        (
            b.file("notes.png", b"just text")?,
            AvatarError::Unsupported,
            "Choose a PNG, JPEG, GIF, or WebP picture.",
        ),
        (
            b.data.path().join("missing.png"),
            AvatarError::Unreadable,
            "Could not read the selected file.",
        ),
    ];
    for (path, reason, shown) in cases {
        b.pick(&path)?;
        let failed = AvatarUpdateState::Failed(reason);
        b.wait("the refusal", |h| {
            let active = h.app_state.active();
            active.is_some_and(|a| a.avatar_update_state == failed)
        })?;
        assert_eq!(b.text("/settings-picture/error").as_deref(), Some(shown));
    }
    assert_eq!(b.server.uploaded_avatar(), None);

    // The next good one clears the error.
    let path = b.file("me.png", PNG)?;
    b.pick(&path)?;
    b.wait_picture(None)?;
    assert!(!b.has("/settings-picture/error"));
    Ok(())
}

#[test]
fn a_server_error_is_shown_and_the_change_can_be_tried_again() -> TestResult {
    let mut b = Bench::new(false)?;
    let path = b.file("me.png", PNG)?;
    b.server.push_fault_for(AVATAR, Fault::Status(500));
    b.pick(&path)?;
    b.wait("the failure", |h| {
        let active = h.app_state.active();
        active.is_some_and(|a| matches!(a.avatar_update_state, AvatarUpdateState::Failed(_)))
    })?;
    let error = b.text("/settings-picture/error").ok_or("no error")?;
    assert!(
        error.contains("500") && !error.contains("me.png"),
        "{error}"
    );
    b.pick(&path)?;
    b.wait_picture(None)?;
    Ok(())
}

#[test]
fn the_organization_can_forbid_changes() -> TestResult {
    let mut b = Bench::new(true)?;
    assert!(!b.has(CHANGE) && !b.has(REMOVE));
    let disabled = "This Organization does not allow changing profile pictures.";
    assert_eq!(b.text("/settings-picture/note").as_deref(), Some(disabled));

    let allowed = |allowed: bool| {
        move |h: &AppHost| {
            let active = h.app_state.active();
            active.is_some_and(|a| a.avatar_changes_disabled != allowed)
        }
    };
    b.server.set_avatar_changes_disabled(false);
    b.wait("the permission", allowed(true))?;
    assert!(b.has(CHANGE));
    b.server.set_avatar_changes_disabled(true);
    b.wait("the ban", allowed(false))?;
    assert!(!b.has(CHANGE));
    Ok(())
}
