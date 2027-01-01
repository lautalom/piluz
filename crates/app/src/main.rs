//! Piluz desktop client. This binary only wires the other crates together.

#![forbid(unsafe_code)]
// Otherwise Windows opens a console window next to Piluz. Debug builds keep it for the log.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::ffi::OsString;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use app::{APP_TITLE, AppHost, RuneUrlSchemeController, UPDATE_CHANNEL, WindowRequest};
use rune::{App, AppSpec, Chrome, ColorScheme, SharedWindowSpec, Tx, Waker};

/// The size a window opens with, in points.
const WINDOW_SIZE: (f32, f32) = (1024.0, 680.0);

/// Wires math to the window, then starts sync, image decoding, notification clicks and
/// replies, `piluz://` registration, and the update checks, except in scripted scenes and headless
/// runs (`--snap`), which stay off the network, out of the keychain, and away from the OS's link
/// handlers.
fn setup(host: &mut AppHost, waker: Waker) {
    // Before the early return, so offline `--scene` windows still render math and decode picked
    // local background images.
    host.set_math_waker(waker.clone());
    if !rune::is_headless() {
        host.set_image_decoder_waker(waker.clone());
    }
    if host.offline_scene || rune::is_headless() {
        return;
    }
    let waker = host.take_poll_waker().unwrap_or(waker);
    host.start_runtime(Some(waker));
    host.install_notification_click_handler();
    host.install_notification_reply_handler();
    host.start_url_schemes();
    host.configure_updater_from_build();
    host.start_update_checks();
}

/// A link the OS opened with the app. `url` can hold a sign-in secret, so it is never logged.
fn on_open_url(host: &mut AppHost, url: &str, tx: &mut Tx) {
    let opened = host.handle_incoming_url(url) && !host.offline_scene && !rune::is_headless();
    // `bring_to_front` raises the main window.
    if opened && !host.focuses_secondary_window() {
        zplatform::bring_to_front();
    }
    run_window_requests(host, tx);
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

fn wants_mcp(args: impl IntoIterator<Item = OsString>) -> bool {
    args.into_iter().any(|arg| arg == "--mcp")
}

fn serve_mcp() -> Result<(), Box<dyn std::error::Error>> {
    let data_dir = app::resolve_data_dir()?;
    app::mcp::serve(&data_dir, std::io::stdin().lock(), std::io::stdout().lock())?;
    Ok(())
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
  --mcp              Let an AI agent save Drafts: serve the Model Context
                     Protocol on stdin and stdout, without a window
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
    run_window_requests(host, tx);
    let cmds = host.view.take_frame_commands();
    if let Some((sans, mono)) = cmds.font_families {
        tx.set_font_families(sans, mono);
    }
    if let Some(scheme) = cmds.color_scheme {
        tx.set_color_scheme(scheme);
    }
    if let Some(title) = host.take_new_title() {
        tx.set_title(title);
    }
    // An image in the row across the top edge of the list changed size. The row below it is held
    // where it is, and at once: held while the image grows, it would move with the next scroll.
    if let Some(row) = cmds.scroll_anchor {
        tx.keep_on_screen(row);
        tx.instant();
    }
    // Where the user was before a restart.
    if let Some(row) = cmds.reveal_row {
        tx.release_stick_bottom(zui::MESSAGE_LIST);
        tx.scroll_key_to(row, 0.0);
    }
    // Someone who went on to type in another field keeps it.
    if cmds.focus_edit_input && !tx.text_focused() {
        tx.focus_when_shown("edit-input", false);
    }
    // The update helper is waiting for this process to exit.
    if host.take_quit_request() {
        host.shutdown();
        tx.quit();
    }
    host_changed || math_changed
}

type HostUpdate = Box<dyn FnOnce(&mut AppHost, &mut Tx) -> bool + Send>;

fn waker_that_polls_without_a_frame(
    run_on_ui_thread: impl Fn(HostUpdate) + Send + Sync + 'static,
) -> Waker {
    let queued = Arc::new(AtomicBool::new(false));
    Arc::new(move || {
        if queued.swap(true, Ordering::AcqRel) {
            return;
        }
        let queued = queued.clone();
        run_on_ui_thread(Box::new(move |host, tx| {
            queued.store(false, Ordering::Release);
            poll(host, 0.0, tx)
        }));
    })
}

/// Opens and focuses the windows the host asked for.
fn run_window_requests(host: &mut AppHost, tx: &mut Tx) {
    for request in host.take_window_requests() {
        match request {
            WindowRequest::Open { key, title } => {
                let scheme = host.view.color_scheme();
                let handle = tx.open_shared_window(organization_window(&key, title, scheme));
                host.window_opened(&key, handle);
            }
            WindowRequest::Focus(key) => tx.focus_window(key),
        }
    }
}

/// The window of one Organization. It shares the host with the main window and runs the same view
/// and poll, each time with its own state (see [`AppHost::enter_window`]).
fn organization_window(key: &str, title: String, scheme: ColorScheme) -> SharedWindowSpec<AppHost> {
    SharedWindowSpec::new(key, title, WINDOW_SIZE, app::view)
        .poll(poll)
        .chrome(window_chrome())
        .color_scheme(scheme)
        .on_open_failed(|_host, reason, _tx| {
            tracing::warn!(error = %reason, "could not open an organization's window");
        })
        .on_close(on_window_close)
}

/// An Organization's window closed, or did not open. The host and the main window go on.
fn on_window_close(host: &mut AppHost, tx: &mut Tx) {
    if let Some(key) = tx.window_key().map(ToOwned::to_owned) {
        host.window_closed(&key);
    }
}

/// Rune ends a quit with `_exit`, which runs no destructor, so [`AppHost`]'s `Drop` is not reached.
fn on_quit(host: &mut AppHost, _tx: &mut Tx) {
    host.shutdown();
}

/// Saved window color scheme read before opening the main window so Light/System mode does not
/// flash dark on startup.
fn initial_color_scheme() -> ColorScheme {
    if cfg!(feature = "scenes") && launched_with("--scene") {
        return ColorScheme::Dark;
    }
    let Ok(data_dir) = app::resolve_data_dir() else {
        return ColorScheme::Dark;
    };
    let Ok(settings) = zstore::AppSettings::load(&data_dir) else {
        return ColorScheme::Dark;
    };
    match settings.prefs.theme_mode {
        zmodel::ThemeMode::Dark => ColorScheme::Dark,
        zmodel::ThemeMode::Light => ColorScheme::Light,
        zmodel::ThemeMode::System => ColorScheme::System,
    }
}

/// The window settings and hooks of the main window, and the hooks that give each window its own
/// state for its turns.
#[cfg(test)]
fn configure(app: App<AppHost>) -> App<AppHost> {
    configure_with_scheme(app, ColorScheme::Dark)
}

fn configure_with_scheme(app: App<AppHost>, scheme: ColorScheme) -> App<AppHost> {
    app.app_id(zplatform::APP_IDENTITY_ID)
        .chrome(window_chrome())
        .color_scheme(scheme)
        .centered()
        .on_open_url(on_open_url)
        .on_quit(on_quit)
        .turn_scope_with_key(AppHost::enter_window, |host, _key| host.leave_window())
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
    if wants_mcp(std::env::args_os().skip(1)) {
        if let Err(err) = serve_mcp() {
            eprintln!("piluz: {err}");
            std::process::exit(1);
        }
        return;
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
        ("channel", |h| {
            h.load_demo_scene(
                Some(zui::demo_channel_view_app_state()),
                zui::PiluzViewState::demo_channel_view(),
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
        ("appearance", |h| {
            h.load_demo_scene(
                Some(zui::demo_channels_app_state()),
                zui::PiluzViewState::demo_appearance(),
            );
        }),
        ("light", |h| {
            let mut view = zui::PiluzViewState::demo_daily_driver();
            view.shared.prefs.theme_mode = zui::ThemeMode::Light;
            view.shared.prefs.theme_preset = zui::ThemePreset::Paper;
            view.shared.prefs.background = zui::BackgroundStyle::Mesh;
            view.shared.prefs.background_strength = zui::BackgroundStrength::Balanced;
            h.load_demo_scene(Some(zui::demo_daily_driver_app_state()), view);
        }),
        ("login", AppHost::show_login),
        ("login-sso", AppHost::show_demo_login_sso),
        ("m5-rtl", AppHost::show_demo_rtl),
        ("mcp-v1-empty", |h| {
            h.load_demo_scene(
                Some(zui::demo_daily_driver_app_state()),
                zui::PiluzViewState::demo_mcp_scene(
                    zui::McpBarVariant::PillPopover,
                    false,
                    false,
                    false,
                ),
            );
        }),
        ("mcp-v1", |h| {
            h.load_demo_scene(
                Some(zui::demo_daily_driver_app_state()),
                zui::PiluzViewState::demo_mcp_scene(
                    zui::McpBarVariant::PillPopover,
                    true,
                    false,
                    false,
                ),
            );
        }),
        ("mcp-v1-hover", |h| {
            h.load_demo_scene(
                Some(zui::demo_daily_driver_app_state()),
                zui::PiluzViewState::demo_mcp_scene(
                    zui::McpBarVariant::PillPopover,
                    true,
                    true,
                    false,
                ),
            );
        }),
        ("mcp-v1-click", |h| {
            h.load_demo_scene(
                Some(zui::demo_daily_driver_app_state()),
                zui::PiluzViewState::demo_mcp_scene(
                    zui::McpBarVariant::PillPopover,
                    true,
                    false,
                    true,
                ),
            );
        }),
        ("mcp-v2", |h| {
            h.load_demo_scene(
                Some(zui::demo_daily_driver_app_state()),
                zui::PiluzViewState::demo_mcp_scene(
                    zui::McpBarVariant::InlineBarModal,
                    true,
                    false,
                    false,
                ),
            );
        }),
        ("mcp-v2-hover", |h| {
            h.load_demo_scene(
                Some(zui::demo_daily_driver_app_state()),
                zui::PiluzViewState::demo_mcp_scene(
                    zui::McpBarVariant::InlineBarModal,
                    true,
                    true,
                    false,
                ),
            );
        }),
        ("mcp-v2-click", |h| {
            h.load_demo_scene(
                Some(zui::demo_daily_driver_app_state()),
                zui::PiluzViewState::demo_mcp_scene(
                    zui::McpBarVariant::InlineBarModal,
                    true,
                    false,
                    true,
                ),
            );
        }),
        ("mcp-v3", |h| {
            h.load_demo_scene(
                Some(zui::demo_daily_driver_app_state()),
                zui::PiluzViewState::demo_mcp_scene(
                    zui::McpBarVariant::StripDrawer,
                    true,
                    false,
                    false,
                ),
            );
        }),
        ("mcp-v3-hover", |h| {
            h.load_demo_scene(
                Some(zui::demo_daily_driver_app_state()),
                zui::PiluzViewState::demo_mcp_scene(
                    zui::McpBarVariant::StripDrawer,
                    true,
                    true,
                    false,
                ),
            );
        }),
        ("mcp-v3-click", |h| {
            h.load_demo_scene(
                Some(zui::demo_daily_driver_app_state()),
                zui::PiluzViewState::demo_mcp_scene(
                    zui::McpBarVariant::StripDrawer,
                    true,
                    false,
                    true,
                ),
            );
        }),
    ];
    #[cfg(not(any(debug_assertions, feature = "scenes")))]
    let scenes: &[Scene] = &[];
    let spec = AppSpec {
        scenes,
        setup: Some(setup),
        poll: Some(poll),
        ..AppSpec::new(APP_TITLE, WINDOW_SIZE, initial_host, app::view)
    };
    let app = configure_with_scheme(App::new(spec), initial_color_scheme());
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
        let ui = handle.clone();
        host.set_poll_waker(waker_that_polls_without_a_frame(move |update| {
            ui.update_if(update);
        }));
        host.set_url_scheme_controller(Arc::new(RuneUrlSchemeController::new(handle)));
        host
    })
    .run();
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use app::MAIN_WINDOW;
    use rune::{Env, Key, KeyEvent, Runtime};
    use zmock::{FEATURE_LEVEL_13_5, Fault, MockConfig, MockServer};
    use zmodel::{AccountId, ActiveView, ConnectionState, ConversationKey, MessageId, UiAction};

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
        let mut ui = unconnected_window_with(data, secrets);
        ui.state.start_runtime(Some(Arc::new(|| {})));
        ui
    }

    fn unconnected_window_with(
        data: &std::path::Path,
        secrets: Arc<zplatform::MemorySecretStore>,
    ) -> Window {
        let host = AppHost::new_offline(data.to_path_buf(), secrets);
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
        if let Some(sub) = login.submission() {
            view.push_intent(zui::HostIntent::Login(sub));
        }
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
            let update = ui.state.view.shared.available_update.as_ref();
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

    #[test]
    fn a_window_that_draws_no_frames_signs_in_and_receives_messages()
    -> Result<(), Box<dyn std::error::Error>> {
        let rt = tokio::runtime::Runtime::new()?;
        let mut config = MockConfig::new(FEATURE_LEVEL_13_5);
        config.poll_wait = Duration::from_millis(500);
        let (email, api_key) = (config.username.clone(), config.api_key.clone());
        let server = rt.block_on(MockServer::spawn(config))?;
        let data = tempfile::tempdir()?;
        let mut ui =
            unconnected_window_with(data.path(), Arc::new(zplatform::MemorySecretStore::new()));
        let (to_ui_thread, updates) = std::sync::mpsc::channel::<HostUpdate>();
        let waker = waker_that_polls_without_a_frame(move |update| {
            let _ = to_ui_thread.send(update);
        });
        ui.state.start_runtime(Some(waker.clone()));
        let run_until = |ui: &mut Window, what: &str, done: &dyn Fn(&Window) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(30);
            while !done(ui) {
                assert!(Instant::now() < deadline, "{what}: timed out");
                if let Ok(update) = updates.recv_timeout(Duration::from_millis(100)) {
                    ui.update_if(update);
                }
            }
        };
        submit_login(&mut ui, server.url().as_str(), email, api_key);
        waker();
        run_until(&mut ui, "sign-in", &is_live);
        let id = MessageId(post(&server, "while hidden", &[]));
        run_until(&mut ui, "the new message", &|ui| {
            let acct = ui.state.app_state.active();
            acct.is_some_and(|a| a.unread.is_unread(id))
        });
        ui.state.shutdown();
        Ok(())
    }

    #[test]
    fn wakes_before_the_poll_share_it_and_a_later_one_gets_its_own() {
        let (to_ui_thread, updates) = std::sync::mpsc::channel::<HostUpdate>();
        let waker = waker_that_polls_without_a_frame(move |update| {
            let _ = to_ui_thread.send(update);
        });
        let mut ui = Runtime::new(
            AppHost::new_scene(),
            app::view,
            (1100.0, 760.0),
            Env::new(true, 1.0),
        );
        for _ in 0..2 {
            for _ in 0..3 {
                waker();
            }
            let queued: Vec<_> = updates.try_iter().collect();
            assert_eq!(queued.len(), 1);
            for update in queued {
                ui.update_if(update);
            }
        }
    }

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
            .push_action(zmodel::UiAction::SetAutoMarkRead(true));
        while ui.state.view.conversation.messages.len() < 100 {
            let messages = &ui.state.view.conversation.messages;
            let (len, before_id) = (messages.len(), messages[0].id);
            let conversation = ui.state.view.conversation.key.clone();
            let conversation = conversation.ok_or("a Conversation is open")?;
            ui.state
                .view
                .push_action(zmodel::UiAction::LoadOlderMessages {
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

        let mut ui = unconnected_window_with(data.path(), secrets);
        let expected = Some(format!("m{}", place.0));
        let first = |ui: &Window| first_in_view(ui).map(|(key, _)| key);
        ui.state.set_window_focused(true);
        turn(&mut ui);
        assert_eq!(first(&ui), expected, "the first frame, from the cache");
        assert_eq!(first_in_view(&ui).map(|(_, y)| y.round()), Some(0.0));
        ui.state.start_runtime(Some(Arc::new(|| {})));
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
        assert!(ui.state.view.pending_intents().is_empty());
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

    /// The Topic's name field and its Cancel button go away when the message is submitted. Focus is
    /// in the text then and stays there, so what is typed next is a reply.
    #[test]
    fn typing_goes_on_in_the_composer_once_a_new_topic_opens()
    -> Result<(), Box<dyn std::error::Error>> {
        let rt = tokio::runtime::Runtime::new()?;
        let row = "composer/new-topic-row";
        for in_flight in [true, false] {
            let data = tempfile::tempdir()?;
            let (server, mut ui, _) = editing_window(&rt, data.path())?;
            wait_for(&mut ui, "edit text", |ui| !ui.state.view.edit_box.loading);
            let v = &mut ui.state.view;
            v.enter_new_topic(zmodel::ChannelId(5), "general".to_owned());
            v.composer.new_topic.replace_text("launch");
            v.composer.body.replace_text("first post");
            ui.settle_all();
            ui.click(&format!("{row}/topic-name"));
            server.push_send_fault(Fault::Delay(Duration::from_millis(300)));
            ui.click("composer/controls/send");
            turn(&mut ui);
            let sending = |ui: &Window| {
                let acct = ui.state.app_state.active();
                acct.is_some_and(|a| a.send_state.is_sending())
            };
            assert!(sending(&ui));
            if !in_flight {
                wait_for(&mut ui, "the sent message", |ui| !sending(ui));
            }
            ui.frame(1.0 / 60.0);
            assert!(ui.find(row).is_none());

            // Out of a text field, `i` opens the Inbox.
            type_text(&mut ui, "ij");
            assert_eq!(ui.state.view.composer.body.text, "ij");
            assert!(matches!(
                &ui.state.view.active_view,
                Some(ActiveView::Conversation(zmodel::ConversationKey::ChannelTopic { topic, .. }))
                    if topic == "launch"
            ));
        }
        Ok(())
    }

    /// The Channel's name in the sidebar opens its Topics, each with its first message, and the name
    /// over an open Topic goes back there.
    #[test]
    fn a_channel_name_shows_its_topics_with_their_first_messages()
    -> Result<(), Box<dyn std::error::Error>> {
        const TOPICS: usize = 30;
        let rt = tokio::runtime::Runtime::new()?;
        let data = tempfile::tempdir()?;
        let mut config = MockConfig::new(FEATURE_LEVEL_13_5);
        config.poll_wait = Duration::from_millis(500);
        let (email, api_key) = (config.username.clone(), config.api_key.clone());
        let server = rt.block_on(MockServer::spawn(config))?;
        for n in 0..TOPICS {
            for text in ["opening", "answer"] {
                let html = format!("<p>{text} {n}</p>");
                server.post_as(11, "Mock Friend", 5, &format!("topic {n}"), &html, &[]);
            }
        }
        let mut ui = window(data.path());
        submit_login(&mut ui, server.url().as_str(), email, api_key);
        let name = "channel-5/header/open";
        wait_for(&mut ui, "sign-in", |ui| {
            let account = ui.state.app_state.active();
            account.is_some_and(|a| a.connection == ConnectionState::Connected)
                && ui.find(name).is_some()
        });

        let drawn = |ui: &Window, text: &str| {
            let row = "/topic-rows/";
            let mut all = ui.elements().into_iter();
            all.any(|e| e.path.contains(row) && e.text.as_deref() == Some(text))
        };
        ui.settle_all();
        ui.click(name);
        let newest = format!("opening {}", TOPICS - 1);
        wait_for(&mut ui, "the first messages", |ui| drawn(ui, &newest));
        assert!(!drawn(&ui, &format!("answer {}", TOPICS - 1)));
        let loaded = |ui: &Window| ui.state.view.conversation.messages.len();
        assert!(loaded(&ui) < TOPICS, "only those near the screen");

        // Scrolling brings the others.
        let (x, y) = ui.find(zui::MESSAGE_LIST).ok_or("no list")?;
        ui.pointer_move(x, y);
        let deadline = Instant::now() + Duration::from_secs(30);
        // Rows grow when their message arrives, which moves the ones below.
        let at_the_end = |ui: &Window| {
            let list = ui
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(zui::MESSAGE_LIST));
            let last = ui
                .elements()
                .into_iter()
                .find(|e| e.path.ends_with("topic-topic 0/open-topic"));
            let in_view = list.zip(last).is_some_and(|(list, last)| {
                last.rect[1] + last.rect[3] <= list.rect[1] + list.rect[3]
            });
            in_view && drawn(ui, "opening 0") && !drawn(ui, "Loading...")
        };
        while !at_the_end(&ui) {
            assert!(Instant::now() < deadline, "the oldest topic: timed out");
            ui.wheel(x, y, -200.0);
            turn(&mut ui);
            std::thread::sleep(Duration::from_millis(2));
        }

        // Neither of its messages was read there: a long first one is cut.
        let unread = |ui: &Window| {
            let account = ui.state.app_state.active();
            account.map(|a| a.unread.channel_unread_count(zmodel::ChannelId(5)))
        };
        assert!(unread(&ui) >= Some(2 * TOPICS));
        ui.settle_all();
        ui.click("topic-topic 0/open-topic");
        let crumb = "heading/crumbs/open-channel";
        wait_for(&mut ui, "the topic", |ui| ui.find(crumb).is_some());
        let typing = |ui: &Window| ui.elements().iter().any(|e| e.focused);
        assert!(!typing(&ui), "keys are shortcuts, not a search");
        ui.settle_all();
        ui.click(crumb);
        wait_for(&mut ui, "the channel again", |ui| drawn(ui, "opening 0"));
        assert!(!typing(&ui), "keys are shortcuts, not a search");
        let view = &ui.state.view.active_view;
        assert_eq!(view, &Some(ActiveView::Channel(zmodel::ChannelId(5))));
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
            ui.state.view.push_action(action);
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

    /// Two Organizations on their own mock servers, signed in and online, in a window that can
    /// open others.
    struct Organizations {
        rt: tokio::runtime::Runtime,
        ui: Window,
        servers: Vec<MockServer>,
        ids: Vec<AccountId>,
        notifier: zplatform::MemoryNotifier,
        log: Log,
        _log_guard: tracing::subscriber::DefaultGuard,
        _data: tempfile::TempDir,
    }

    /// A round of the main window, then one of each Organization's window.
    fn turn_all(ui: &mut Window) {
        turn(ui);
        let keys: Vec<String> = ui
            .shared_window_keys()
            .into_iter()
            .map(Into::into)
            .collect();
        for key in keys {
            ui.with_window(&key, turn);
        }
    }

    fn wait_for_all(ui: &mut Window, what: &str, done: impl Fn(&mut Window) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !done(ui) {
            assert!(Instant::now() < deadline, "{what}: timed out");
            turn_all(ui);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// What `f` says of the host during a turn of the window `key`.
    fn within<T>(ui: &mut Window, key: &str, f: impl FnOnce(&AppHost) -> T) -> Option<T> {
        ui.with_window(key, |window| {
            let mut result = None;
            window.update(|host, _| result = Some(f(host)));
            result
        })?
    }

    /// The messages the view shows, as text.
    fn texts(host: &AppHost) -> Vec<String> {
        let messages = &host.view.conversation.messages;
        messages.iter().map(|m| m.body.plain_text()).collect()
    }

    fn shows(host: &AppHost, text: &str) -> bool {
        texts(host).iter().any(|t| t.contains(text))
    }

    fn send(window: &mut Window, text: &str) {
        window.settle_all();
        window.click("composer/body");
        type_text(window, text);
        window.settle_all();
        window.click("composer/controls/send");
        turn(window);
    }

    impl Organizations {
        fn sign_in() -> Result<Self, Box<dyn std::error::Error>> {
            let rt = tokio::runtime::Runtime::new()?;
            let data = tempfile::tempdir()?;
            let notifier = zplatform::MemoryNotifier::new();
            let secrets = Arc::new(zplatform::MemorySecretStore::new());
            let mut host = AppHost::new_offline(data.path().to_path_buf(), secrets)
                .with_notifier(Arc::new(notifier.clone()));
            host.set_seen_debounce(Duration::from_millis(20));
            host.start_runtime(Some(Arc::new(|| {})));
            let (log, guard) = Log::start();
            let size = (1100.0, 760.0);
            let spec = AppSpec::new(APP_TITLE, size, AppHost::new_scene, app::view);
            let mut ui = configure(App::new(spec))
                .init(move || host)
                .headless_runtime(size, Env::new(true, 1.0));
            let mut servers = Vec::new();
            for (n, name) in ["Zune", "Labs"].into_iter().enumerate() {
                let mut config = MockConfig::new(FEATURE_LEVEL_13_5);
                config.poll_wait = Duration::from_millis(200);
                let (email, api_key) = (config.username.clone(), config.api_key.clone());
                let server = rt.block_on(MockServer::spawn(config))?;
                submit_login(&mut ui, server.url().as_str(), email, api_key);
                wait_for(&mut ui, "sign-in", |ui| {
                    let accounts = &ui.state.app_state.accounts;
                    accounts.len() == n + 1
                        && accounts
                            .iter()
                            .all(|a| a.connection == ConnectionState::Connected)
                        && ui.state.view.active_draft_key().is_some()
                });
                // Both servers have the same fixtures. A name tells them apart.
                ui.state.app_state.accounts[n].realm_name = name.to_owned();
                servers.push(server);
            }
            let accounts = &ui.state.app_state.accounts;
            let ids: Vec<AccountId> = accounts.iter().map(|a| a.id.clone()).collect();
            let select = UiAction::SelectAccount(ids[0].clone());
            ui.state.view.push_action(select);
            turn(&mut ui);
            ui.window_focus(true);
            turn(&mut ui);
            Ok(Self {
                rt,
                ui,
                servers,
                ids,
                notifier,
                log,
                _log_guard: guard,
                _data: data,
            })
        }

        fn key(&self) -> String {
            app::window_key(&self.ids[1])
        }

        /// Presses "Open in new window" beside the second Organization, in the main window.
        fn open_second(&mut self) {
            self.ui.settle_all();
            self.ui.click("org-switcher-trigger");
            turn_all(&mut self.ui);
            self.ui.settle_all();
            self.ui
                .click(&format!("org-switcher-new-window-{}", self.ids[1]));
            turn_all(&mut self.ui);
            turn_all(&mut self.ui);
        }

        /// The Channel and Topic open in the Organization `i`.
        fn open_topic(&self, i: usize) -> Option<(u64, String)> {
            let acct = self.ui.state.app_state.account(&self.ids[i])?;
            match acct.active_conversation.as_ref()? {
                ConversationKey::ChannelTopic { channel_id, topic } => {
                    Some((channel_id.0, topic.clone()))
                }
                ConversationKey::DirectMessage(_) => None,
            }
        }

        /// Has somebody else mention the user where the Organization `i` is open.
        fn post(&self, i: usize, text: &str) -> Result<MessageId, String> {
            let (channel, topic) = self.open_topic(i).ok_or("no Topic is open")?;
            let html = format!("<p>{text}</p>");
            let id = self.servers[i].post_as(11, "Iago", channel, &topic, &html, &["mentioned"]);
            Ok(MessageId(id))
        }

        fn is_read(&self, i: usize, id: MessageId) -> bool {
            let acct = self.ui.state.app_state.account(&self.ids[i]);
            let message = acct.and_then(|a| a.messages.get(id));
            message.is_some_and(|m| m.flags.iter().any(|f| f == "read"))
        }

        /// Waits until message `id` of the Organization `i` is in the model.
        fn arrives(&mut self, i: usize, id: MessageId) {
            let account = self.ids[i].clone();
            wait_for_all(&mut self.ui, "a posted message", |ui| {
                let acct = ui.state.app_state.account(&account);
                acct.is_some_and(|a| a.messages.get(id).is_some())
            });
        }
    }

    #[test]
    fn a_second_organization_opens_in_its_own_window_once() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut orgs = Organizations::sign_in()?;
        let key = orgs.key();
        assert!(orgs.ui.shared_window_keys().is_empty());
        orgs.open_second();
        assert_eq!(orgs.ui.shared_window_keys(), [key.as_str()]);
        let active = |host: &AppHost| host.app_state.active_account.clone();
        assert_eq!(active(&orgs.ui.state), Some(orgs.ids[0].clone()));
        assert_eq!(
            within(&mut orgs.ui, &key, active),
            Some(Some(orgs.ids[1].clone()))
        );
        assert!(!orgs.ui.state.view.is_org_switcher_open());
        let shown = orgs.ui.with_window(&key, |w| w.find("composer").is_some());
        assert_eq!(shown, Some(true));

        // Asked for again, it comes forward.
        orgs.ui.window_focus(true);
        assert_eq!(orgs.ui.focused_window_key(), Some(MAIN_WINDOW));
        orgs.open_second();
        assert_eq!(orgs.ui.shared_window_keys(), [key.as_str()]);
        assert_eq!(orgs.ui.focused_window_key(), Some(key.as_str()));

        // So it does when the Organization is chosen in the main window, which stays as it is.
        orgs.ui.window_focus(true);
        let select = UiAction::SelectAccount(orgs.ids[1].clone());
        orgs.ui.state.view.push_action(select);
        turn_all(&mut orgs.ui);
        assert_eq!(orgs.ui.focused_window_key(), Some(key.as_str()));
        assert_eq!(active(&orgs.ui.state), Some(orgs.ids[0].clone()));

        // Choosing the other one in the second window brings the main window forward.
        let first = orgs.ids[0].clone();
        orgs.ui.with_window(&key, |w| {
            w.update(|host, _| {
                let select = UiAction::SelectAccount(first);
                host.view.push_action(select);
            });
            turn(w);
        });
        assert_eq!(orgs.ui.focused_window_key(), Some(MAIN_WINDOW));
        assert_eq!(
            within(&mut orgs.ui, &key, active),
            Some(Some(orgs.ids[1].clone()))
        );
        Ok(())
    }

    #[test]
    fn both_windows_navigate_type_send_and_update_on_their_own()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut orgs = Organizations::sign_in()?;
        orgs.open_second();
        let key = orgs.key();

        // Half-typed text in one window stays out of the other.
        orgs.ui.settle_all();
        orgs.ui.click("composer/body");
        type_text(&mut orgs.ui, "draft in the first");
        let typed = |host: &AppHost| host.view.composer.body.text.clone();
        assert_eq!(within(&mut orgs.ui, &key, typed).as_deref(), Some(""));
        orgs.ui
            .with_window(&key, |w| send(w, "sent from the second"));
        assert_eq!(typed(&orgs.ui.state), "draft in the first");
        wait_for_all(&mut orgs.ui, "the second's message", |ui| {
            within(ui, &key, |host| shows(host, "sent from the second")) == Some(true)
        });
        assert!(!shows(&orgs.ui.state, "sent from the second"));
        orgs.ui.settle_all();
        orgs.ui.click("composer/controls/send");
        wait_for_all(&mut orgs.ui, "the first's message", |ui| {
            shows(&ui.state, "draft in the first")
        });
        assert_eq!(
            within(&mut orgs.ui, &key, |host| shows(host, "draft in the first")),
            Some(false)
        );

        // Messages arrive in both without either being touched.
        orgs.post(0, "live one")?;
        orgs.post(1, "live two")?;
        wait_for_all(&mut orgs.ui, "live messages", |ui| {
            shows(&ui.state, "live one")
                && within(ui, &key, |host| shows(host, "live two")) == Some(true)
        });
        assert!(!shows(&orgs.ui.state, "live two"));

        // The Inbox in one leaves the other where it was.
        let inbox =
            |host: &AppHost| matches!(host.view.active_view, Some(ActiveView::Inbox { .. }));
        orgs.ui.with_window(&key, |w| {
            w.settle_all();
            w.click("view-inbox");
            turn(w);
        });
        assert_eq!(within(&mut orgs.ui, &key, inbox), Some(true));
        assert!(!inbox(&orgs.ui.state));

        // A setting changed in one holds for both.
        orgs.ui.with_window(&key, |w| {
            w.update(|host, _| {
                let muted = zui::SettingsChange::NotificationsMuted(true);
                host.view.push_intent(zui::HostIntent::Settings(muted));
            });
        });
        turn_all(&mut orgs.ui);
        assert!(orgs.ui.state.view.shared.prefs.notifications_muted);
        let muted = within(&mut orgs.ui, &key, |host| {
            host.view.shared.prefs.notifications_muted
        });
        assert_eq!(muted, Some(true));
        Ok(())
    }

    #[test]
    fn only_the_focused_window_marks_read_and_holds_back_notifications()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut orgs = Organizations::sign_in()?;
        orgs.open_second();
        let key = orgs.key();
        assert!(
            orgs.ui
                .state
                .app_state
                .accounts
                .iter()
                .all(|a| a.auto_mark_read)
        );

        for (focused, other) in [(1, 0), (0, 1)] {
            match focused {
                0 => orgs.ui.window_focus(true),
                _ => {
                    orgs.ui.with_window(&key, |w| w.window_focus(true));
                }
            }
            let expected = if focused == 0 { MAIN_WINDOW } else { &key };
            assert_eq!(orgs.ui.focused_window_key(), Some(expected));
            turn_all(&mut orgs.ui);
            let before = orgs.notifier.sent().len();
            let seen = orgs.post(focused, "seen at once")?;
            let missed = orgs.post(other, "nobody looks")?;
            orgs.arrives(focused, seen);
            orgs.arrives(other, missed);
            let account = orgs.ids[focused].clone();
            wait_for_all(&mut orgs.ui, "marked read", |ui| {
                let acct = ui.state.app_state.account(&account);
                let message = acct.and_then(|a| a.messages.get(seen));
                message.is_some_and(|m| m.flags.iter().any(|f| f == "read"))
            });
            assert!(!orgs.is_read(other, missed), "its window has no focus");
            let sent = orgs.notifier.sent();
            assert_eq!(sent.len(), before + 1, "{sent:?}");
            let link = sent.last().and_then(|n| n.deep_link.clone());
            let link = link.unwrap_or_default();
            assert!(link.contains(&orgs.ids[other].0), "{link}");
        }
        Ok(())
    }

    #[test]
    fn closing_a_second_window_leaves_the_rest_running() -> Result<(), Box<dyn std::error::Error>> {
        let mut orgs = Organizations::sign_in()?;
        orgs.open_second();
        let key = orgs.key();
        // Text typed since the last poll is kept.
        orgs.ui.with_window(&key, |w| {
            w.settle_all();
            w.click("composer/body");
            type_text(w, "unsent");
            w.key(KeyEvent::from(Key::Text("!".to_owned())));
            w.frame(1.0 / 60.0);
        });
        assert!(orgs.ui.request_close_window(&key));
        assert!(orgs.ui.shared_window_keys().is_empty());
        assert!(!orgs.ui.window_closed());
        turn_all(&mut orgs.ui);
        assert_eq!(orgs.log.shutdowns(), 0);

        // The closed window's Organization still syncs.
        let id = orgs.post(1, "while closed")?;
        orgs.arrives(1, id);
        orgs.ui.window_focus(true);
        turn_all(&mut orgs.ui);
        assert!(!orgs.is_read(1, id));

        orgs.open_second();
        assert_eq!(orgs.ui.shared_window_keys(), [key.as_str()]);
        let reopened = within(&mut orgs.ui, &key, |host| {
            let draft = host.view.composer.body.text.clone();
            (draft, shows(host, "while closed"))
        });
        assert_eq!(reopened, Some(("unsent!".to_owned(), true)));
        orgs.ui.with_window(&key, |w| send(w, " sent"));
        wait_for_all(&mut orgs.ui, "sent after reopening", |ui| {
            within(ui, &key, |host| shows(host, "sent")) == Some(true)
        });
        assert_eq!(orgs.log.shutdowns(), 0);
        Ok(())
    }

    #[test]
    fn removing_an_organization_closes_its_window() -> Result<(), Box<dyn std::error::Error>> {
        for from_main in [false, true] {
            let mut orgs = Organizations::sign_in()?;
            orgs.open_second();
            let key = orgs.key();
            if from_main {
                let remove = UiAction::RemoveAccount(orgs.ids[1].clone());
                orgs.ui.state.view.push_action(remove);
            } else {
                orgs.ui.with_window(&key, |w| {
                    for button in ["org-switcher-trigger", "remove-org", "confirm-remove-org"] {
                        w.settle_all();
                        w.click(button);
                        w.frame(1.0 / 60.0);
                    }
                });
            }
            turn_all(&mut orgs.ui);
            turn_all(&mut orgs.ui);
            assert!(orgs.ui.shared_window_keys().is_empty(), "{from_main}");
            let state = &orgs.ui.state.app_state;
            assert_eq!(state.accounts.len(), 1);
            assert_eq!(state.active_account.as_ref(), Some(&orgs.ids[0]));
            assert!(!orgs.ui.state.view.login.open);
            assert_eq!(orgs.log.shutdowns(), 0);
            orgs.ui.settle_all();
            send(&mut orgs.ui, "still here");
            wait_for_all(&mut orgs.ui, "a message after the removal", |ui| {
                shows(&ui.state, "still here")
            });
        }
        Ok(())
    }

    #[test]
    fn closing_the_main_window_shuts_the_host_down_once_with_others_open()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut orgs = Organizations::sign_in()?;
        orgs.open_second();
        orgs.ui.request_quit(rune::QuitReason::User);
        assert!(orgs.ui.quitted());
        assert!(orgs.ui.shared_window_keys().is_empty());
        assert_eq!(orgs.log.shutdowns(), 1);
        let Organizations { ui, log, .. } = orgs;
        drop(ui);
        assert_eq!(log.shutdowns(), 1);
        Ok(())
    }

    #[test]
    fn a_link_opens_in_its_organizations_window() -> Result<(), Box<dyn std::error::Error>> {
        let mut orgs = Organizations::sign_in()?;
        let key = orgs.key();
        let link = |id: &AccountId, topic: &str| {
            zplatform::format_deep_link(&zplatform::DeepLinkTarget::ChannelTopic {
                account_id: id.0.clone(),
                channel_id: 5,
                topic: topic.to_owned(),
            })
        };
        let topic = |host: &AppHost| match &host.view.active_view {
            Some(ActiveView::Conversation(ConversationKey::ChannelTopic { topic, .. })) => {
                topic.clone()
            }
            _ => String::new(),
        };
        let open = |ui: &mut Window, url: String| {
            ui.update(|host, tx| on_open_url(host, &url, tx));
            turn_all(ui);
        };

        // Without a window of its own, the main one switches.
        open(&mut orgs.ui, link(&orgs.ids[1], "in main"));
        let state = &orgs.ui.state;
        assert_eq!(state.app_state.active_account.as_ref(), Some(&orgs.ids[1]));
        assert_eq!(topic(state), "in main");
        open(&mut orgs.ui, link(&orgs.ids[0], "first"));

        orgs.open_second();
        orgs.ui.window_focus(true);
        open(&mut orgs.ui, link(&orgs.ids[1], "in its own"));
        assert_eq!(orgs.ui.focused_window_key(), Some(key.as_str()));
        assert_eq!(
            within(&mut orgs.ui, &key, topic).as_deref(),
            Some("in its own")
        );
        assert_eq!(topic(&orgs.ui.state), "first");
        open(&mut orgs.ui, link(&orgs.ids[0], "back"));
        assert_eq!(orgs.ui.focused_window_key(), Some(MAIN_WINDOW));
        assert_eq!(topic(&orgs.ui.state), "back");
        Ok(())
    }

    /// The Organization on screen can have a second window too. Both then show one Draft.
    #[test]
    fn two_windows_on_one_organization_share_its_draft() -> Result<(), Box<dyn std::error::Error>> {
        let mut orgs = Organizations::sign_in()?;
        let key = app::window_key(&orgs.ids[0]);
        orgs.ui
            .state
            .view
            .push_intent(zui::HostIntent::OpenOrgWindow(orgs.ids[0].clone()));
        turn_all(&mut orgs.ui);
        turn_all(&mut orgs.ui);
        assert_eq!(orgs.ui.shared_window_keys(), [key.as_str()]);
        let typed = |host: &AppHost| host.view.composer.body.text.clone();
        orgs.ui.settle_all();
        orgs.ui.click("composer/body");
        type_text(&mut orgs.ui, "one");
        assert_eq!(within(&mut orgs.ui, &key, typed).as_deref(), Some("one"));
        orgs.ui.with_window(&key, |w| {
            w.settle_all();
            w.click("composer/body");
            type_text(w, " two");
        });
        let both = within(&mut orgs.ui, &key, typed).unwrap_or_default();
        assert!(both.contains("one") && both.contains(" two"), "{both}");
        assert_eq!(typed(&orgs.ui.state), both);
        Ok(())
    }

    /// "Add Organization" in a second window opens the form in the main one.
    #[test]
    fn adding_an_organization_from_a_second_window_brings_the_main_one_forward()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut orgs = Organizations::sign_in()?;
        orgs.open_second();
        let key = orgs.key();
        orgs.ui.with_window(&key, |w| {
            w.window_focus(true);
            for button in ["org-switcher-trigger", "add-org"] {
                w.settle_all();
                w.click(button);
                w.frame(1.0 / 60.0);
            }
        });
        turn_all(&mut orgs.ui);
        assert!(orgs.ui.state.view.login.open);
        assert_eq!(orgs.ui.focused_window_key(), Some(MAIN_WINDOW));
        let login = within(&mut orgs.ui, &key, |host| host.view.login.open);
        assert_eq!(login, Some(false));

        let config = MockConfig::new(FEATURE_LEVEL_13_5);
        let (email, api_key) = (config.username.clone(), config.api_key.clone());
        let third = orgs.rt.block_on(MockServer::spawn(config))?;
        submit_login(&mut orgs.ui, third.url().as_str(), email, api_key);
        wait_for_all(&mut orgs.ui, "a third Organization", |ui| {
            ui.state.app_state.accounts.len() == 3 && !ui.state.view.login.open
        });
        let organizations = within(&mut orgs.ui, &key, |host| host.view.organizations.len());
        assert_eq!(organizations, Some(3));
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
    fn the_mcp_flag_matches_exactly() {
        let wants = |args: &[&str]| wants_mcp(args.iter().map(OsString::from));
        assert!(wants(&["--mcp"]));
        assert!(!wants(&[]));
        assert!(!wants(&["--mcp=1", "--mcps", "piluz://x?--mcp"]));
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
        let common = ["-h, --help", "-V, --version", "--mcp", app::DATA_DIR_ENV];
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
            "wants_mcp(",
            "rune::single_instance(",
            "initial_host",
        ] {
            assert!(help < at(later), "{later}");
        }
    }
}
