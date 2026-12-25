//! Piluz desktop client. This binary only wires the other crates together.

#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::sync::Arc;

use app::{AppHost, RuneUrlSchemeController};
use rune::{App, AppSpec, Tx, Waker};

/// Wires display math to the window, then starts sync, image decoding, notification clicks,
/// `piluz://` registration, and the update check, except in scripted scenes and headless runs
/// (`--snap`), which stay off the network, out of the keychain, and away from the OS's link
/// handlers.
fn setup(host: &mut AppHost, waker: Waker) {
    // Before the early return, so an offline `--scene m4-daily` still renders display math.
    host.set_math_waker(waker.clone());
    if host.offline_scene || rune::is_headless() {
        return;
    }
    host.start_runtime(Some(waker));
    host.install_notification_click_handler();
    host.start_url_schemes();
    host.configure_updater_from_build();
    host.trigger_update_check();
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

/// Whether this launch renders or shows a scripted scene. Such a run must neither hand itself
/// to a running Piluz nor take its links.
fn is_scripted_run() -> bool {
    launched_with("--snap") || launched_with("--scene") || rune::is_headless()
}

/// The state a launch starts from: an empty offline host for a `--scene` run, which replaces
/// it anyway, else the user's cached Accounts.
fn initial_host() -> AppHost {
    if launched_with("--scene") {
        AppHost::new_scene()
    } else {
        AppHost::new_from_env()
    }
}

fn poll(host: &mut AppHost, _now: f64, _tx: &mut Tx) -> bool {
    // Both run every time: `poll_math` also flushes renders a full queue held back.
    let host_changed = host.poll_once();
    let math_changed = host.poll_math();
    host_changed || math_changed
}

fn main() {
    // Before logging, the single-instance lock, and the data directory, so it has no side effects.
    if wants_version(std::env::args_os().skip(1)) {
        println!("piluz {}", env!("CARGO_PKG_VERSION"));
        return;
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
    let spec = AppSpec {
        scenes: &[
            ("skeleton", AppHost::reset_offline_scene),
            ("m1-rich", AppHost::show_demo_rich),
            ("m2-live", AppHost::show_demo_live),
            ("m3-write", AppHost::show_demo_write),
            ("m4-daily", AppHost::show_demo_daily_driver),
            ("login", AppHost::show_login),
            ("login-sso", AppHost::show_demo_login_sso),
            ("m5-rtl", AppHost::show_demo_rtl),
        ],
        setup: Some(setup),
        poll: Some(poll),
        ..AppSpec::new("Piluz", (1024.0, 680.0), initial_host, app::view)
    };
    let app = App::new(spec)
        .app_id(zplatform::APP_IDENTITY_ID)
        .on_open_url(on_open_url);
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
    use super::*;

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
}
