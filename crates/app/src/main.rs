//! Piluz desktop client. This binary only wires the other crates together: no SQL or HTTP
//! calls of its own.

#![forbid(unsafe_code)]

use app::AppHost;
use rune::{AppSpec, Tx, Waker};

/// Cached state from SQLite, painted before any network call.
fn init() -> AppHost {
    AppHost::new_from_env()
}

/// Starts sync and image decoding, except in scripted scenes and headless runs (`--snap`),
/// which stay off the network and out of the keychain.
fn setup(host: &mut AppHost, waker: Waker) {
    if host.offline_scene || rune::is_headless() {
        return;
    }
    host.start_runtime(Some(waker));
}

fn poll(host: &mut AppHost, _now: f64, _tx: &mut Tx) -> bool {
    host.poll_once()
}

fn main() {
    if let Err(err) = zplatform::logging::init_redacting_tracing() {
        eprintln!("piluz: {err}");
    }
    tracing::info!(
        min_feature_level = zapi::MIN_FEATURE_LEVEL,
        store_schema = zstore::SCHEMA_VERSION,
        "starting Piluz"
    );
    rune::run(AppSpec {
        scenes: &[
            ("skeleton", AppHost::reset_offline_scene),
            ("m1-rich", AppHost::show_demo_rich),
            ("m2-live", AppHost::show_demo_live),
            ("m3-write", AppHost::show_demo_write),
            ("login", AppHost::show_login),
        ],
        setup: Some(setup),
        poll: Some(poll),
        ..AppSpec::new("Piluz", (1024.0, 680.0), init, zui::view::<AppHost>)
    });
}
