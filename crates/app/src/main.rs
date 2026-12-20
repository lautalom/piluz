//! Zune desktop client. This crate only wires the other crates together: no SQL or HTTP
//! calls of its own.

#![forbid(unsafe_code)]

use rune::AppSpec;
use zmodel::AppState;
use zui::ZuneViewState;

/// Initial window state: the empty model projected for the views. M1 replaces this with
/// cached state loaded from `zstore` before any network reconciliation.
fn init() -> ZuneViewState {
    ZuneViewState::from_app_state(&AppState::default())
}

fn main() {
    if let Err(err) = zplatform::logging::init_redacting_tracing() {
        eprintln!("zune: {err}");
    }
    tracing::info!(
        min_feature_level = zapi::MIN_FEATURE_LEVEL,
        store_schema = zstore::SCHEMA_VERSION,
        "starting Zune"
    );
    rune::run(AppSpec {
        scenes: &[("skeleton", |_| {})],
        ..AppSpec::new("Zune", (1024.0, 680.0), init, zui::view)
    });
}
