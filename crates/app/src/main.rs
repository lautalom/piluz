//! Piluz desktop client. This binary only wires the other crates together.

#![forbid(unsafe_code)]
// Otherwise Windows opens a console window next to Piluz. Debug builds keep it for the log.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::ffi::OsString;
use std::sync::Arc;

use app::{AppHost, RuneUrlSchemeController, UPDATE_CHANNEL};
use rune::{App, AppSpec, Chrome, ColorScheme, Tx, Waker};

/// Wires math to the window, then starts sync, image decoding, notification clicks and
/// replies, `piluz://` registration, and the update checks, except in scripted scenes and headless
/// runs (`--snap`), which stay off the network, out of the keychain, and away from the OS's link
/// handlers.
fn setup(host: &mut AppHost, waker: Waker) {
    // Before the early return, so an offline `--scene m4-daily` still renders math.
    host.set_math_waker(waker.clone());
    if host.offline_scene || rune::is_headless() {
        return;
    }
    host.start_runtime(Some(waker));
    host.install_notification_click_handler();
    host.install_notification_reply_handler();
    host.start_url_schemes();
    host.configure_updater_from_build();
    host.start_update_checks();
}

/// A link the OS opened with the app. `url` can hold a sign-in secret, so it is never logged.
fn on_open_url(host: &mut AppHost, url: &str, _tx: &mut Tx) {
    if host.handle_incoming_url(url) && !host.offline_scene && !rune::is_headless() {
        zplatform::bring_to_front();
    }
}

/// Whether `args` holds the flag `name`, alone or as `name=value`.
fn has_flag(args: impl IntoIterator<Item = OsString>, name: &str) -> bool {
    args.into_iter().any(|arg| {
        arg.to_str()
            .is_some_and(|arg| arg.split('=').next() == Some(name))
    })
}

fn launched_with(name: &str) -> bool {
    has_flag(std::env::args_os().skip(1), name)
}

/// Whether `args` asks for the version. Only the exact flags count, so a link or another flag's
/// value that contains one does not.
fn wants_version(args: impl IntoIterator<Item = OsString>) -> bool {
    args.into_iter()
        .any(|arg| arg == "--version" || arg == "-V")
}

/// Whether `args` asks for the usage text, under the same rule as [`wants_version`].
fn wants_help(args: impl IntoIterator<Item = OsString>) -> bool {
    args.into_iter().any(|arg| arg == "--help" || arg == "-h")
}

/// What `--help` prints. It lists only what this build handles: `--install-linux` and
/// `--uninstall-linux` on Linux, `--snap` and `--scene` in debug builds.
fn usage() -> String {
    let mut text = String::from(
        "\
Usage: piluz [OPTIONS] [URL]

Piluz is an unofficial native desktop client for Zulip.
URL is a piluz:// link, or the zulip:// link that ends a browser sign-in.

Options:
  -h, --help         Print this help and exit
  -V, --version      Print the version and release channel and exit
",
    );
    if cfg!(target_os = "linux") {
        text.push_str(
            "  --install-linux [--prefix <DIR>] [--no-xdg]
                     Install a copy that can update itself and exit. Must come
                     first. <DIR> defaults to ~/.local/lib/piluz, and --no-xdg
                     adds no menu entry
  --uninstall-linux [--prefix <DIR>]
                     Remove that copy, keep your data and exit. Must come first
",
        );
    }
    if cfg!(feature = "scenes") {
        text.push_str(
            "  --snap <FILE>      Render one frame to a PNG without a window (scenes builds)
  --scene <NAME>     Show a demo screen, such as skeleton (scenes builds)
",
        );
    }
    text.push_str(
        "
Environment:
  PILUZ_DATA_DIR     Directory for accounts and cached messages
  PILUZ_LOG          Log level: error, warn, info (default), debug, trace or off
",
    );
    text
}

/// What `--version` prints: `piluz <version> (<channel>)`. An installed Piluz accepts an update
/// only when the new binary answers with exactly this line for the version it downloaded.
fn version_banner() -> String {
    format!("piluz {} ({})", env!("CARGO_PKG_VERSION"), UPDATE_CHANNEL)
}

/// Whether `args` asks Rune to render to a file or show a scripted scene.
fn has_scripted_flag(args: impl IntoIterator<Item = OsString>) -> bool {
    args.into_iter().any(|arg| {
        arg.to_str()
            .is_some_and(|arg| matches!(arg.split('=').next(), Some("--snap" | "--scene")))
    })
}

/// Whether this launch renders or shows a scripted scene. Such a run must neither hand itself
/// to a running Piluz nor take its links. `main` refuses the flags in release builds.
fn is_scripted_run() -> bool {
    (cfg!(feature = "scenes") && has_scripted_flag(std::env::args_os().skip(1)))
        || rune::is_headless()
}

/// The state a launch starts from: an empty offline host for a `--scene` run, which replaces
/// it anyway, else the user's cached Accounts.
fn initial_host() -> AppHost {
    if cfg!(feature = "scenes") && launched_with("--scene") {
        AppHost::new_scene()
    } else {
        AppHost::new_from_env()
    }
}

fn poll(host: &mut AppHost, _now: f64, tx: &mut Tx) -> bool {
    // Both run every time: `poll_math` also flushes renders a full queue held back.
    let host_changed = host.poll_once();
    let math_changed = host.poll_math();
    // An image in the row across the top edge of the list changed size. The row below it is held
    // where it is, and at once: held while the image grows, it would move with the next scroll.
    if let Some(row) = host.view.take_scroll_anchor() {
        tx.keep_on_screen(row);
        tx.instant();
    }
    // Where the user was before a restart.
    if let Some(row) = host.view.take_reveal_row() {
        tx.release_stick_bottom(zui::MESSAGE_LIST);
        tx.scroll_key_to(row, 0.0);
    }
    // Someone who went on to type in another field keeps it.
    if host.view.take_focus_edit_input() && !tx.text_focused() {
        tx.focus_when_shown("edit-input", false);
    }
    // The update helper is waiting for this process to exit.
    if host.take_quit_request() {
        host.shutdown();
        tx.quit();
    }
    host_changed || math_changed
}

/// Rune ends a quit with `_exit`, which runs no destructor, so [`AppHost`]'s `Drop` is not reached.
fn on_quit(host: &mut AppHost, _tx: &mut Tx) {
    host.shutdown();
}

/// The window settings and hooks of the main window.
fn configure(app: App<AppHost>) -> App<AppHost> {
    app.app_id(zplatform::APP_IDENTITY_ID)
        .chrome(window_chrome())
        .color_scheme(ColorScheme::Dark)
        .centered()
        .on_open_url(on_open_url)
        .on_quit(on_quit)
}

/// A standard titled window. By default Rune draws the app under a transparent macOS titlebar,
/// where the close, minimize, and zoom buttons would cover the start of the sidebar's header. Linux
/// and Windows keep their native frame either way.
fn window_chrome() -> Chrome {
    Chrome {
        full_size_content: false,
        ..Chrome::DEFAULT
    }
}

fn main() {
    // Exits when this process was started as the update helper. Before `--help` and `--version`,
    // because the helper's own arguments contain `--version <new version>` and those of the
    // Piluz it restarts, and before the single-instance lock, which the version being replaced still holds.
    zplatform::updater::run_apply_helper_if_asked(env!("CARGO_PKG_VERSION"), UPDATE_CHANNEL);
    // Both before logging, the single-instance lock, and the data directory, so they have no side
    // effects.
    if wants_help(std::env::args_os().skip(1)) {
        print!("{}", usage());
        return;
    }
    if wants_version(std::env::args_os().skip(1)) {
        println!("{}", version_banner());
        return;
    }
    // Rune ignores these flags in a release build, which would open the user's Accounts instead
    // of the scene that was asked for.
    if !cfg!(feature = "scenes") && has_scripted_flag(std::env::args_os().skip(1)) {
        eprintln!("piluz: --snap and --scene are only available in builds with the scenes feature");
        std::process::exit(2);
    }
    if let Err(err) = zplatform::logging::init_redacting_tracing() {
        eprintln!("piluz: {err}");
    }
    // Rune names the desktop file it registers link schemes under after this id; `App::app_id`
    // below only covers the window.
    rune::set_app_id(zplatform::APP_IDENTITY_ID);
    rune::url_schemes([zplatform::PILUZ_URL_SCHEME, zplatform::ZULIP_SSO_URL_SCHEME]);
    if !is_scripted_run() && !rune::single_instance(zplatform::APP_IDENTITY_ID) {
        // The running Piluz has this launch's link now.
        return;
    }
    tracing::info!(
        min_feature_level = zapi::MIN_FEATURE_LEVEL,
        store_schema = zstore::SCHEMA_VERSION,
        "starting Piluz"
    );
    type Scene = (&'static str, fn(&mut AppHost));
    #[cfg(any(debug_assertions, feature = "scenes"))]
    let scenes: &[Scene] = &[
        ("skeleton", AppHost::reset_offline_scene),
        ("m1-rich", |h| {
            h.load_demo_scene(
                Some(zui::demo_app_state()),
                zui::PiluzViewState::demo_rich(),
            );
        }),
        ("m2-live", |h| {
            h.load_demo_scene(
                Some(zui::demo_live_app_state()),
                zui::PiluzViewState::demo_live(),
            );
        }),
        ("m3-write", |h| {
            h.load_demo_scene(
                Some(zui::demo_write_app_state()),
                zui::PiluzViewState::demo_write(),
            );
        }),
        ("m4-daily", |h| {
            h.load_demo_scene(
                Some(zui::demo_daily_driver_app_state()),
                zui::PiluzViewState::demo_daily_driver(),
            );
        }),
        ("dm-inbox", |h| {
            h.load_demo_scene(
                Some(zui::demo_dm_inbox_app_state()),
                zui::PiluzViewState::demo_dm_inbox(),
            );
        }),
        ("dm-inbox-empty", |h| {
            h.load_demo_scene(None, zui::PiluzViewState::demo_dm_inbox_empty());
        }),
        ("unread", |h| {
            h.load_demo_scene(None, zui::PiluzViewState::demo_unread());
        }),
        ("signed-out", |h| {
            h.load_demo_scene(None, zui::PiluzViewState::demo_signed_out());
        }),
        ("sidebar-channels", |h| {
            h.load_demo_scene(
                Some(zui::demo_channels_app_state()),
                zui::PiluzViewState::demo_channels(),
            );
        }),
        ("channel-browser", |h| {
            h.load_demo_scene(
                Some(zui::demo_channels_app_state()),
                zui::PiluzViewState::demo_channel_browser(),
            );
        }),
        ("settings", |h| {
            h.load_demo_scene(
                Some(zui::demo_channels_app_state()),
                zui::PiluzViewState::demo_settings(),
            );
        }),
        ("login", AppHost::show_login),
        ("login-sso", AppHost::show_demo_login_sso),
        ("m5-rtl", AppHost::show_demo_rtl),
    ];
    #[cfg(not(any(debug_assertions, feature = "scenes")))]
    let scenes: &[Scene] = &[];
    let spec = AppSpec {
        scenes,
        setup: Some(setup),
        poll: Some(poll),
        ..AppSpec::new("Piluz", (1024.0, 680.0), initial_host, app::view)
    };
    let app = configure(App::new(spec));
    // On macOS this would replace the Dock icon that Piluz.app takes from its .icns.
    #[cfg(not(target_os = "macos"))]
    if !is_scripted_run()
        && let Err(err) = rune::set_app_icon(include_bytes!(
            "../../../packaging/icons/app.piluz.client-256.png"
        ))
    {
        tracing::warn!("could not set window icon: {err}");
    }
    let handle = app.handle();
    // Outside a `--scene` run, cached state from SQLite, painted before any network call.
    app.init(move || {
        let mut host = initial_host();
        host.set_url_scheme_controller(Arc::new(RuneUrlSchemeController::new(handle)));
        host
    })
    .run();
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use rune::{Env, Key, KeyEvent, Runtime};
    use zmock::{FEATURE_LEVEL_13_5, Fault, MockConfig, MockServer};
    use zmodel::{ActiveView, ConnectionState, MessageId};

    use super::*;

    type Window = Runtime<AppHost>;

    #[test]
    fn the_macos_window_buttons_stay_off_the_content() {
        assert!(!window_chrome().full_size_content);
        assert_eq!(window_chrome().titlebar_inset(), 0.0);
        assert!(Chrome::DEFAULT.titlebar_inset() > 0.0);
    }

    /// One turn of the window's loop: the poll hook, then a frame.
    fn turn(ui: &mut Window) {
        ui.update(|host, tx| {
            poll(host, 0.0, tx);
        });
        ui.frame(1.0 / 60.0);
    }

    fn wait_for(ui: &mut Window, what: &str, done: impl Fn(&Window) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !done(ui) {
            assert!(Instant::now() < deadline, "{what}: timed out");
            turn(ui);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Each key gets a turn, as it does when typed by hand.
    fn type_text(ui: &mut Window, s: &str) {
        for c in s.chars() {
            ui.key(KeyEvent::from(Key::Text(c.to_string())));
            turn(ui);
        }
        // The poll that sends the last key to the model.
        turn(ui);
    }

    fn window(data: &std::path::Path) -> Window {
        window_with(data, Arc::new(zplatform::MemorySecretStore::new()))
    }

    fn window_with(data: &std::path::Path, secrets: Arc<zplatform::MemorySecretStore>) -> Window {
        let mut host = AppHost::new_offline(data.to_path_buf(), secrets);
        host.start_runtime(Some(Arc::new(|| {})));
        Runtime::new(host, app::view, (1100.0, 760.0), Env::new(true, 1.0))
    }

    /// An image in the row across the top edge of the message list grows by 140 pt when it is
    /// decoded. The poll that puts it in holds the rows below it.
    #[test]
    fn a_decoded_image_across_the_top_edge_moves_nothing_below_it() {
        const IMAGE: &str = "https://chat.zune.test/user_uploads/1/a.png";
        let mut host = AppHost::new_scene();
        host.app_state = zui::demo_app_state();
        let window = &mut host.app_state.accounts[0].messages;
        let conv = window.conversation.clone();
        let Some(template) = window.iter().next().cloned() else {
            panic!("the demo has messages");
        };
        let html = |id: u64| match id {
            30 => format!(
                r#"<div class="message_inline_image"><a href="{IMAGE}"><img src="{IMAGE}"></a></div>"#
            ),
            _ => format!("<p>message {id}</p>"),
        };
        let views = (1..=60).map(|id| zmodel::MessageView {
            id: MessageId(id),
            body: std::sync::Arc::new(zrender::parse_zulip_html(
                &html(id),
                "https://chat.zune.test",
            )),
            widget: None,
            reactions: Vec::new(),
            ..template.clone()
        });
        let views = views.collect();
        window.reset(conv);
        window.finish_resync(views, true);
        host.view = zui::PiluzViewState::from_app_state(&host.app_state);
        assert_eq!(host.view.referenced_media_urls(), [IMAGE]);

        let mut ui = Runtime::new(host, app::view, (1100.0, 760.0), Env::new(true, 1.0));
        let top = |ui: &Window, key: &str| {
            let elements = ui.elements();
            let suffix = format!("/{key}");
            let found = elements.iter().find(|e| e.path.ends_with(&suffix));
            found.map(|e| e.rect[1])
        };
        let above = |ui: &Window| top(ui, "messages").zip(top(ui, "m30")).map(|(l, m)| l - m);
        for _ in 0..12 {
            ui.settle_all();
            turn(&mut ui);
        }
        let Some((x, y)) = ui.find("messages") else {
            panic!("no message list");
        };
        ui.pointer_move(x, y);
        for _ in 0..400 {
            if above(&ui).is_some_and(|by| by <= 100.0) {
                break;
            }
            ui.wheel(x, y, 10.0);
            turn(&mut ui);
        }
        for _ in 0..60 {
            turn(&mut ui);
        }
        assert!(above(&ui).is_some_and(|by| (50.0..=100.0).contains(&by)));

        let (before, row) = (top(&ui, "m32"), top(&ui, "m30"));
        let pixels = rune::Pixels::from_rgba(300, 320, vec![200; 300 * 320 * 4]);
        ui.state.view.insert_media(IMAGE.to_owned(), pixels, 0);
        turn(&mut ui);
        assert_eq!(top(&ui, "m32"), before);
        let up = row.zip(top(&ui, "m30")).map(|(was, now)| was - now);
        assert_eq!(up, Some(140.0), "the row grew upward");

        // The row has its new height already, so a scroll now goes as far as asked.
        ui.wheel(x, y, 30.0);
        for _ in 0..60 {
            turn(&mut ui);
        }
        let moved = before.zip(top(&ui, "m32")).map(|(was, now)| now - was);
        assert!(
            moved.is_some_and(|by| (by - 30.0).abs() <= 1.0),
            "{moved:?}"
        );
    }

    /// Everything logged on this thread, for the tests below.
    #[derive(Clone, Default)]
    struct Log(Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for Log {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let mut log = self
                .0
                .lock()
                .map_err(|_| std::io::Error::other("poisoned"))?;
            log.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Log {
        /// Captures this thread's log until the guard is dropped.
        fn start() -> (Self, tracing::subscriber::DefaultGuard) {
            let log = Self::default();
            let writer = log.clone();
            let subscriber = zplatform::logging::build_redacting_subscriber(
                move || writer.clone(),
                tracing::level_filters::LevelFilter::INFO,
            );
            (log, tracing::subscriber::set_default(subscriber))
        }

        /// How many times [`AppHost::shutdown`] stopped the network.
        fn shutdowns(&self) -> usize {
            let log = self.0.lock().map(|log| log.clone()).unwrap_or_default();
            String::from_utf8_lossy(&log)
                .matches("network stopped")
                .count()
        }
    }

    #[test]
    fn closing_the_window_shuts_the_host_down_once() -> Result<(), Box<dyn std::error::Error>> {
        let data = tempfile::tempdir()?;
        let secrets = Arc::new(zplatform::MemorySecretStore::new());
        let mut host = AppHost::new_offline(data.path().to_path_buf(), secrets);
        host.start_runtime(None);
        let (log, _guard) = Log::start();
        let size = (1100.0, 760.0);
        // `init` replaces the spec's state, as it does in `main`.
        let spec = AppSpec {
            poll: Some(poll),
            ..AppSpec::new("Piluz", size, AppHost::new_scene, app::view)
        };
        let mut ui = configure(App::new(spec))
            .init(move || host)
            .headless_runtime(size, Env::new(true, 1.0));
        ui.frame(1.0 / 60.0);
        assert_eq!(log.shutdowns(), 0);
        ui.request_quit(rune::QuitReason::User);
        assert!(ui.quitted());
        assert_eq!(log.shutdowns(), 1);
        // The destructor that a headless window still runs.
        drop(ui);
        assert_eq!(log.shutdowns(), 1);
        Ok(())
    }

    fn submit_login(ui: &mut Window, realm_url: &str, email: String, api_key: String) {
        let view = &mut ui.state.view;
        let login = &mut view.login;
        login.realm_url.replace_text(realm_url);
        login.email.replace_text(email);
        login.api_key.replace_text(api_key);
        view.pending_login = login.submission();
    }

    /// Signs in to a mock server and opens the edit box of the user's own newest message, whose
    /// text is still on its way.
    fn editing_window(
        rt: &tokio::runtime::Runtime,
        data: &std::path::Path,
    ) -> Result<(MockServer, Window, MessageId), Box<dyn std::error::Error>> {
        let mut config = MockConfig::new(FEATURE_LEVEL_13_5);
        config.poll_wait = Duration::from_millis(500);
        let (email, api_key, me) = (
            config.username.clone(),
            config.api_key.clone(),
            config.user_id,
        );
        let server = rt.block_on(MockServer::spawn(config))?;
        let own = MessageId(server.post_as(
            me,
            "Mock User",
            5,
            "edit-focus",
            "<p>lunch at noon</p>",
            &["read"],
        ));

        let mut ui = window(data);
        submit_login(&mut ui, server.url().as_str(), email, api_key);

        let edit = format!("m{}/meta/actions/edit", own.0);
        wait_for(&mut ui, "sign-in", |ui| {
            let online = ui
                .state
                .app_state
                .active()
                .is_some_and(|a| a.connection == ConnectionState::Connected);
            online && ui.find(&edit).is_some()
        });
        ui.settle_all();
        server.push_fault_for(
            &format!("/api/v1/messages/{}", own.0),
            Fault::Delay(Duration::from_millis(300)),
        );
        ui.click(&edit);
        turn(&mut ui);
        // The raw-message fetch is delayed so `turn` finishes before the answer arrives.
        assert!(ui.state.view.edit_box.loading);
        assert_eq!(ui.state.view.edit_box.message_id, Some(own));
        Ok((server, ui, own))
    }

    fn offers_an_update(ui: &mut Window) -> zplatform::MemoryUpdater {
        let updater = zplatform::MemoryUpdater::with_update(zplatform::UpdateInfo {
            version: "9.9.9".to_owned(),
            notes_url: None,
            blocked_after_rollback: false,
        });
        updater.set_can_self_update(true);
        ui.state.set_updater(Arc::new(updater.clone()));
        ui.state.trigger_update_check();
        updater
    }

    /// Someone who is signed in to an Organization that is offline.
    fn signed_in_window(data: &std::path::Path) -> Window {
        let mut ui = window(data);
        let id = zmodel::AccountId("acct-1".to_owned());
        let account = zmodel::AccountState::new(id.clone(), "https://chat.zune.test/");
        ui.state.app_state.accounts.push(account);
        ui.state.app_state.active_account = Some(id);
        let host = &mut ui.state;
        host.view.login.open = false;
        host.view.sync_from_app_state(&host.app_state);
        ui
    }

    fn reaches(ui: &mut Window, install: zui::UpdateInstall) {
        wait_for(ui, &format!("{install:?}"), |ui| {
            let update = ui.state.view.available_update.as_ref();
            update.is_some_and(|u| u.install == install)
        });
    }

    fn wait_for_quit(ui: &mut Window, log: &Log) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            turn(ui);
            if let Some(request) = ui.take_shell_request() {
                assert_eq!(format!("{request:?}"), "Quit");
                return Ok(());
            }
            assert_eq!(log.shutdowns(), 0);
            if Instant::now() >= deadline {
                return Err("Piluz never quit".to_owned());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn one_click_updates_and_restarts() -> Result<(), Box<dyn std::error::Error>> {
        use zplatform::{StageProgress, StageStep};
        let data = tempfile::tempdir()?;
        let (log, _guard) = Log::start();
        let mut ui = signed_in_window(data.path());
        let updater = offers_an_update(&mut ui);
        updater.set_progress(vec![StageProgress {
            step: StageStep::Downloading,
            done: 40,
            total: Some(100),
        }])?;
        updater.set_hold_staging(true);
        reaches(&mut ui, zui::UpdateInstall::Available);
        ui.settle_all();
        ui.click("update-available");
        let downloading = zui::UpdateInstall::Downloading(zui::UpdateProgress {
            step: zui::UpdateStep::Downloading,
            percent: Some(40),
        });
        reaches(&mut ui, downloading);
        turn(&mut ui);
        let elements = ui.elements();
        let shown = elements
            .iter()
            .find(|e| e.path.ends_with("update-available/text"));
        assert_eq!(
            shown.and_then(|e| e.text.as_deref()),
            Some("Downloading update, 40%")
        );

        // Cancelled, nothing restarts, and the update is offered again.
        ui.settle_all();
        ui.click("update-cancel");
        reaches(&mut ui, zui::UpdateInstall::Available);
        updater.set_hold_staging(false);
        for _ in 0..50 {
            turn(&mut ui);
            std::thread::sleep(Duration::from_millis(2));
        }
        reaches(&mut ui, zui::UpdateInstall::Available);
        assert_eq!(updater.applied_count(), 0);
        assert_eq!(ui.take_shell_request(), None);

        // One click from here to the restart.
        ui.settle_all();
        ui.click("update-available");
        wait_for_quit(&mut ui, &log)?;
        // Rune exits without running a destructor, so this has to be done by now.
        assert_eq!(log.shutdowns(), 1);
        assert_eq!(updater.applied_count(), 1);
        turn(&mut ui);
        assert_eq!(ui.take_shell_request(), None, "it asks once");
        drop(ui);
        assert_eq!(log.shutdowns(), 1);
        Ok(())
    }

    #[test]
    fn a_failed_restart_leaves_piluz_running_and_can_be_tried_again()
    -> Result<(), Box<dyn std::error::Error>> {
        let data = tempfile::tempdir()?;
        let (log, _guard) = Log::start();
        let mut ui = signed_in_window(data.path());
        let updater = offers_an_update(&mut ui);
        reaches(&mut ui, zui::UpdateInstall::Available);

        updater.set_fail_installs(true);
        ui.settle_all();
        ui.click("update-available");
        reaches(&mut ui, zui::UpdateInstall::Failed);
        updater.set_fail_installs(false);

        updater.set_fail_applies(true);
        ui.settle_all();
        ui.click("update-available");
        reaches(&mut ui, zui::UpdateInstall::RestartFailed);
        turn(&mut ui);
        ui.settle_all();
        assert!(ui.find("update-error/text").is_some());
        assert_eq!(ui.take_shell_request(), None);

        // Dismissed, it waits for a click and does not try again by itself.
        ui.click("update-error/dismiss");
        updater.set_fail_applies(false);
        for _ in 0..50 {
            turn(&mut ui);
            std::thread::sleep(Duration::from_millis(2));
        }
        reaches(&mut ui, zui::UpdateInstall::Ready);
        assert_eq!(updater.applied_count(), 0);
        ui.settle_all();
        ui.click("update-available");
        wait_for_quit(&mut ui, &log)?;
        assert_eq!(updater.applied_count(), 1);
        Ok(())
    }

    const HISTORY: u64 = 140;

    /// The key and the distance from the top of the list of the first message in view.
    fn first_in_view(ui: &Window) -> Option<(String, f32)> {
        let elements = ui.elements();
        let list = elements.iter().find(|e| e.path.ends_with("/messages"))?;
        let top = list.rect[1];
        elements
            .iter()
            .filter(|e| !e.exiting && e.rect[1] >= top - 1.5)
            .filter_map(|e| {
                let key = e.path.rsplit('/').next()?;
                key.strip_prefix('m')?.parse::<u64>().ok()?;
                Some((key.to_owned(), e.rect[1] - top))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
    }

    /// Signs in to a server whose Topic has [`HISTORY`] messages, scrolls far back, and quits.
    /// Returns the first message in view, too.
    fn read_back_and_quit(
        rt: &tokio::runtime::Runtime,
        data: &std::path::Path,
        secrets: &Arc<zplatform::MemorySecretStore>,
    ) -> Result<(MockServer, MessageId), Box<dyn std::error::Error>> {
        let mut config = MockConfig::new(FEATURE_LEVEL_13_5);
        config.poll_wait = Duration::from_millis(500);
        let (email, api_key) = (config.username.clone(), config.api_key.clone());
        let server = rt.block_on(MockServer::spawn(config))?;
        for i in 0..HISTORY {
            post(&server, &format!("walrusword {i}"), &["read"]);
        }
        let mut ui = window_with(data, secrets.clone());
        submit_login(&mut ui, server.url().as_str(), email, api_key);
        wait_for(&mut ui, "sign-in", is_live);
        ui.state
            .view
            .pending_actions
            .push(zmodel::UiAction::SetAutoMarkRead(true));
        while ui.state.view.conversation.messages.len() < 100 {
            let messages = &ui.state.view.conversation.messages;
            let (len, before_id) = (messages.len(), messages[0].id);
            let conversation = ui.state.view.conversation.key.clone();
            let conversation = conversation.ok_or("a Conversation is open")?;
            ui.state
                .view
                .pending_actions
                .push(zmodel::UiAction::LoadOlderMessages {
                    conversation,
                    before_id,
                });
            wait_for(&mut ui, "an older page", |ui| {
                ui.state.view.conversation.messages.len() > len
            });
        }
        let goal = ui.state.view.conversation.messages[20].id;
        let (x, y) = ui.find("messages").ok_or("a message list")?;
        ui.pointer_move(x, y);
        for _ in 0..2_000 {
            if matches!(ui.state.view.reading_place(), zui::ReadingPlace::At(id) if id <= goal) {
                break;
            }
            ui.wheel(x, y, 60.0);
            turn(&mut ui);
        }
        // Not `settle_all`, which goes back to the newest message.
        for _ in 0..60 {
            turn(&mut ui);
        }
        let zui::ReadingPlace::At(place) = ui.state.view.reading_place() else {
            return Err("the list is not scrolled".into());
        };
        assert!(place <= goal, "{place:?} {goal:?}");
        ui.state.shutdown();
        Ok((server, place))
    }

    fn post(server: &MockServer, text: &str, flags: &[&str]) -> u64 {
        let html = format!("<p>{text}</p>");
        server.post_as(11, "Mock Friend", 5, "restart", &html, flags)
    }

    fn is_live(ui: &Window) -> bool {
        ui.state.app_state.active().is_some_and(|a| {
            a.connection == ConnectionState::Connected
                && !a.messages.is_awaiting_resync()
                && !a.messages.is_empty()
        })
    }

    #[test]
    fn a_restart_opens_the_same_messages_and_reads_none_of_the_new_ones()
    -> Result<(), Box<dyn std::error::Error>> {
        let rt = tokio::runtime::Runtime::new()?;
        let data = tempfile::tempdir()?;
        let secrets = Arc::new(zplatform::MemorySecretStore::new());
        let (server, place) = read_back_and_quit(&rt, data.path(), &secrets)?;
        let settings = std::fs::read_to_string(data.path().join("settings.json"))?;
        assert!(settings.contains("top_message"), "{settings}");
        assert!(!settings.contains("walrusword"), "{settings}");
        for i in 0..20 {
            post(&server, &format!("new {i}"), &[]);
        }

        let mut ui = window_with(data.path(), secrets);
        let expected = Some(format!("m{}", place.0));
        let first = |ui: &Window| first_in_view(ui).map(|(key, _)| key);
        ui.state.set_window_focused(true);
        turn(&mut ui);
        assert_eq!(first(&ui), expected, "the first frame, from the cache");
        assert_eq!(first_in_view(&ui).map(|(_, y)| y.round()), Some(0.0));
        // The newest page replaces the cached messages, and older ones are loaded back to the place.
        wait_for(&mut ui, "the place", |ui| {
            let messages = &ui.state.view.conversation.messages;
            is_live(ui)
                && messages.iter().any(|m| m.id == place)
                && messages.iter().any(|m| m.unread)
        });
        let until = Instant::now() + Duration::from_millis(1_200);
        while Instant::now() < until {
            turn(&mut ui);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(first(&ui), expected);
        assert!(ui.state.view.auto_mark_read);
        let unread = |ui: &Window| {
            let messages = &ui.state.view.conversation.messages;
            messages.iter().filter(|m| m.unread).count()
        };
        assert_eq!(unread(&ui), 20, "nobody has seen them");

        // The list is the reader's again.
        let (x, y) = ui.find("messages").ok_or("a message list")?;
        ui.pointer_move(x, y);
        ui.wheel(x, y, -300.0);
        for _ in 0..60 {
            turn(&mut ui);
        }
        let later = first(&ui).ok_or("a message in view")?;
        assert!(Some(&later) > expected.as_ref(), "{later} {expected:?}");
        Ok(())
    }

    #[test]
    fn a_link_wins_over_the_place_of_the_last_run() -> Result<(), Box<dyn std::error::Error>> {
        let rt = tokio::runtime::Runtime::new()?;
        let data = tempfile::tempdir()?;
        let secrets = Arc::new(zplatform::MemorySecretStore::new());
        let (_server, place) = read_back_and_quit(&rt, data.path(), &secrets)?;
        for topic in ["restart", "elsewhere"] {
            let mut ui = window_with(data.path(), secrets.clone());
            let account = ui.state.app_state.active_account.clone();
            let account = account.ok_or("an Account")?;
            let link = zplatform::format_deep_link(&zplatform::DeepLinkTarget::ChannelTopic {
                account_id: account.0,
                channel_id: 5,
                topic: topic.to_owned(),
            });
            assert!(ui.state.handle_incoming_url(&link));
            for _ in 0..5 {
                turn(&mut ui);
            }
            let conversation = zmodel::ConversationKey::channel_topic(zmodel::ChannelId(5), topic);
            assert_eq!(ui.state.view.conversation.key, Some(conversation));
            wait_for(&mut ui, "the link", |ui| {
                ui.state.app_state.active().is_some_and(|a| {
                    a.connection == ConnectionState::Connected && !a.messages.is_awaiting_resync()
                })
            });
            for _ in 0..20 {
                turn(&mut ui);
            }
            let first = first_in_view(&ui).map(|(key, _)| key);
            assert_ne!(first, Some(format!("m{}", place.0)));
            if topic == "restart" {
                assert_eq!(ui.state.view.reading_place(), zui::ReadingPlace::Latest);
            }
            // Quitting here would save another place for the next round.
            std::fs::copy(
                data.path().join("settings.json"),
                data.path().join("settings.bak"),
            )?;
            drop(ui);
            std::fs::rename(
                data.path().join("settings.bak"),
                data.path().join("settings.json"),
            )?;
        }
        Ok(())
    }

    #[test]
    fn the_edit_box_takes_typing_as_soon_as_its_text_arrives()
    -> Result<(), Box<dyn std::error::Error>> {
        let rt = tokio::runtime::Runtime::new()?;
        let data = tempfile::tempdir()?;
        let (_server, mut ui, own) = editing_window(&rt, data.path())?;
        let view = ui.state.view.active_view.clone();
        assert!(matches!(view, Some(ActiveView::Conversation(_))));

        // `i` opens the Inbox when no edit is under way. It also drops the focus request the
        // Edit button made.
        ui.key(KeyEvent::from(Key::Text("i".to_owned())));
        ui.frame(1.0 / 60.0);
        assert!(ui.state.view.edit_box.loading);
        assert!(ui.state.view.pending_actions.is_empty());
        wait_for(&mut ui, "edit text", |ui| !ui.state.view.edit_box.loading);
        assert_eq!(ui.state.view.active_view, view);

        ui.frame(1.0 / 60.0);
        type_text(&mut ui, " (edited)");
        assert!(ui.find(&format!("m{}/edit/edit-input", own.0)).is_some());
        assert_eq!(ui.state.view.edit_box.text.text, "lunch at noon (edited)");
        assert_eq!(ui.state.view.active_view, view);
        let saved = ui.state.app_state.active().and_then(|a| a.editing.as_ref());
        assert_eq!(
            saved.map(|e| e.content.0.as_str()),
            Some("lunch at noon (edited)")
        );
        Ok(())
    }

    #[test]
    fn an_arriving_edit_text_does_not_take_focus_from_the_composer()
    -> Result<(), Box<dyn std::error::Error>> {
        let rt = tokio::runtime::Runtime::new()?;
        let data = tempfile::tempdir()?;
        let (_server, mut ui, _) = editing_window(&rt, data.path())?;
        ui.click("composer/body");
        ui.key(KeyEvent::from(Key::Text("h".to_owned())));
        ui.frame(1.0 / 60.0);
        wait_for(&mut ui, "edit text", |ui| !ui.state.view.edit_box.loading);
        type_text(&mut ui, "i");
        assert_eq!(ui.state.view.composer.body.text, "hi");
        assert_eq!(ui.state.view.edit_box.text.text, "lunch at noon");
        Ok(())
    }

    /// The Topic's name field, its Cancel button, and Retry go away once the message is sent. Rune
    /// moves focus on them to the text, and focus in the text stays there, so what is typed next
    /// is a reply.
    #[test]
    fn typing_goes_on_in_the_composer_once_a_new_topic_opens()
    -> Result<(), Box<dyn std::error::Error>> {
        let rt = tokio::runtime::Runtime::new()?;
        let row = "composer/new-topic-row";
        let retry = "composer/send-error/retry";
        for focused in [
            "composer/body",
            &format!("{row}/topic-name"),
            &format!("{row}/leave-new-topic"),
            retry,
        ] {
            let data = tempfile::tempdir()?;
            let (server, mut ui, _) = editing_window(&rt, data.path())?;
            wait_for(&mut ui, "edit text", |ui| !ui.state.view.edit_box.loading);
            let v = &mut ui.state.view;
            v.enter_new_topic(zmodel::ChannelId(5), "general".to_owned());
            v.composer.new_topic.replace_text("launch");
            v.composer.body.replace_text("first post");
            ui.settle_all();
            let mut send = "composer/controls/send";
            if focused == retry {
                server.push_fault_for("/api/v1/messages", Fault::GatewayStatus(400));
                ui.click(send);
                wait_for(&mut ui, "the refusal", |ui| ui.find(retry).is_some());
                ui.settle_all();
                send = retry;
            }
            server.push_fault_for("/api/v1/messages", Fault::Delay(Duration::from_millis(300)));
            ui.click(send);
            turn(&mut ui);
            if focused.ends_with("leave-new-topic") {
                // Tab gets there without pressing it.
                ui.click(&format!("{row}/topic-name"));
                ui.key(KeyEvent::from(Key::Tab));
            } else if focused != retry {
                ui.click(focused);
            }
            turn(&mut ui);
            let sending = |ui: &Window| {
                let acct = ui.state.app_state.active();
                acct.is_some_and(|a| a.send_state.is_sending())
            };
            assert!(sending(&ui));
            wait_for(&mut ui, "the new Topic", |ui| !sending(ui));
            ui.frame(1.0 / 60.0);
            assert!(ui.find(row).is_none());

            // Out of a text field, `i` opens the Inbox.
            type_text(&mut ui, "ij");
            assert_eq!(ui.state.view.composer.body.text, "ij", "{focused}");
            assert!(matches!(
                &ui.state.view.active_view,
                Some(ActiveView::Conversation(zmodel::ConversationKey::ChannelTopic { topic, .. }))
                    if topic == "launch"
            ));
        }
        Ok(())
    }

    #[test]
    fn a_file_picked_after_switching_organization_uploads_to_the_first_one()
    -> Result<(), Box<dyn std::error::Error>> {
        let rt = tokio::runtime::Runtime::new()?;
        let data = tempfile::tempdir()?;
        let mut ui = window(data.path());
        let mut servers = Vec::new();
        for n in 1..=2 {
            let mut config = MockConfig::new(FEATURE_LEVEL_13_5);
            config.poll_wait = Duration::from_millis(500);
            let (email, api_key) = (config.username.clone(), config.api_key.clone());
            let server = rt.block_on(MockServer::spawn(config))?;
            submit_login(&mut ui, server.url().as_str(), email, api_key);
            wait_for(&mut ui, "sign-in", |ui| {
                let accounts = &ui.state.app_state.accounts;
                accounts.len() == n
                    && accounts
                        .iter()
                        .all(|a| a.connection == ConnectionState::Connected)
                    && ui.state.view.active_draft_key().is_some()
            });
            servers.push(server);
        }
        // The same fixtures on both servers, so both have this Conversation open.
        let ids: Vec<_> = ui
            .state
            .app_state
            .accounts
            .iter()
            .map(|a| a.id.clone())
            .collect();
        let select = |ui: &mut Window, i: usize| {
            let action = zmodel::UiAction::SelectAccount(ids[i].clone());
            ui.state.view.pending_actions.push(action);
            turn(ui);
            assert_eq!(ui.state.app_state.active_account.as_ref(), Some(&ids[i]));
        };
        select(&mut ui, 0);
        let key = ui.state.view.active_draft_key();
        ui.settle_all();
        ui.click("composer/controls/attach");
        assert!(ui.file_dialog().is_some());
        select(&mut ui, 1);
        assert_eq!(ui.state.view.active_draft_key(), key);

        let file = data.path().join("report.txt");
        std::fs::write(&file, "for the first Organization")?;
        ui.resolve_file_dialog(Some(file))?;
        let link = |ui: &Window, i: usize| -> Option<String> {
            let drafts = &ui.state.app_state.accounts[i].drafts;
            let (_, rest) = drafts.get(key.as_ref()?)?.0.split_once("](")?;
            Some(rest.split(')').next()?.to_owned())
        };
        wait_for(&mut ui, "upload", |ui| {
            link(ui, 0).is_some() || link(ui, 1).is_some()
        });
        assert_eq!(link(&ui, 1), None, "the second Organization's Draft");
        assert_eq!(ui.state.view.composer.body.text, "");
        let Some(url) = link(&ui, 0) else {
            panic!("no link in the first Organization's Draft");
        };
        let fetch = |server: &MockServer| -> Option<Vec<u8>> {
            let client = zapi::ZulipClient::new(server.credentials()).ok()?;
            rt.block_on(client.fetch_authorized_bytes(&url)).ok()
        };
        assert_eq!(
            fetch(&servers[0]).as_deref(),
            Some(&b"for the first Organization"[..])
        );
        assert_eq!(fetch(&servers[1]), None);
        Ok(())
    }

    #[test]
    fn flags_match_alone_or_with_an_inline_value() {
        let has = |args: &[&str]| has_flag(args.iter().map(OsString::from), "--scene");
        assert!(has(&["--snap", "out.png", "--scene", "skeleton"]));
        assert!(has(&["--scene=skeleton"]));
        assert!(!has(&["--snap", "out.png"]));
        assert!(!has(&["--scenery", "scene", "piluz://x?--scene"]));
        assert!(!has(&[]));
    }

    #[test]
    fn scripted_flags_do_not_match_inside_links() {
        let scripted = |args: &[&str]| has_scripted_flag(args.iter().map(OsString::from));
        assert!(scripted(&["--snap"]));
        assert!(scripted(&["--snap=out.png"]));
        assert!(scripted(&["--scene"]));
        assert!(scripted(&["--scene=m4-daily"]));
        assert!(!scripted(&["--version"]));
        assert!(!scripted(&["-V"]));
        assert!(!scripted(&[]));
        assert!(!scripted(&["piluz://conversation/acct/dm/1?x=--scene"]));
    }

    #[test]
    fn the_version_banner_names_the_channel() {
        let expected = format!("piluz {} (stable)", env!("CARGO_PKG_VERSION"));
        // Test builds set no channel, unless the developer's shell does.
        if option_env!("PILUZ_UPDATE_CHANNEL").is_none_or(str::is_empty) {
            assert_eq!(version_banner(), expected);
        }
        let (name, channel) = version_banner()
            .split_once(" (")
            .map(|(name, rest)| (name.to_owned(), rest.to_owned()))
            .unwrap_or_default();
        assert_eq!(name, format!("piluz {}", env!("CARGO_PKG_VERSION")));
        assert_eq!(channel, format!("{UPDATE_CHANNEL})"));
    }

    #[test]
    fn version_flags_match_exactly() {
        let wants = |args: &[&str]| wants_version(args.iter().map(OsString::from));
        assert!(wants(&["--version"]));
        assert!(wants(&["-V"]));
        assert!(wants(&["--scene", "skeleton", "--version"]));
        assert!(!wants(&[]));
        assert!(!wants(&["-v"]));
        assert!(!wants(&["--version=1"]));
        assert!(!wants(&["--versions"]));
        assert!(!wants(&["piluz://x?--version", "piluz://x/-V"]));
        assert!(!wants(&["--snap=--version"]));
    }

    #[test]
    fn help_flags_match_exactly() {
        let wants = |args: &[&str]| wants_help(args.iter().map(OsString::from));
        assert!(wants(&["--help"]));
        assert!(wants(&["-h"]));
        assert!(wants(&["--scene", "skeleton", "--help"]));
        assert!(!wants(&[]));
        assert!(!wants(&["-H"]));
        assert!(!wants(&["-help"]));
        assert!(!wants(&["-hV"]));
        assert!(!wants(&["--help=1"]));
        assert!(!wants(&["--helpful"]));
        assert!(!wants(&["piluz://x?--help", "piluz://x/-h", "zulip://-h"]));
        assert!(!wants(&["--snap=--help", "--prefix=-h"]));
    }

    #[test]
    fn the_usage_text_lists_what_this_build_handles() {
        let usage = usage();
        assert!(usage.starts_with("Usage: piluz [OPTIONS] [URL]\n"));
        let common = ["-h, --help", "-V, --version", app::DATA_DIR_ENV];
        for name in common
            .into_iter()
            .chain([zplatform::logging::LOG_LEVEL_ENV])
        {
            assert!(usage.contains(name), "{name}: {usage}");
        }
        for (names, listed) in [
            (
                ["--install-linux", "--uninstall-linux"],
                cfg!(target_os = "linux"),
            ),
            (["--snap", "--scene"], cfg!(feature = "scenes")),
        ] {
            for name in names {
                assert_eq!(usage.contains(name), listed, "{name}: {usage}");
            }
        }
        assert!(usage.lines().all(|line| line.len() <= 80), "{usage}");
        assert!(usage.ends_with('\n') && !usage.ends_with("\n\n"));
    }

    /// `tests/m5_ship.rs` runs the binary for this on Linux. The order holds on every platform.
    #[test]
    fn help_is_answered_after_the_update_helper_and_before_any_side_effect() {
        let source = include_str!("main.rs");
        let main = source.split("\nfn main() {").nth(1).unwrap_or_default();
        let at = |call: &str| {
            main.find(call)
                .unwrap_or_else(|| panic!("main() does not call {call}"))
        };
        let help = at("wants_help(");
        assert!(at("run_apply_helper_if_asked(") < help);
        for later in [
            "wants_version(",
            "init_redacting_tracing(",
            "rune::single_instance(",
            "initial_host",
        ] {
            assert!(help < at(later), "{later}");
        }
    }
}
