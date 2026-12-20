//! Mock Zulip server with fault injection for Zune tests.
//!
//! M0 ships the crate skeleton and canned responses that round-trip through `zapi` types.
//! The HTTP server and fault injection (`BAD_EVENT_QUEUE_ID`, rate limits, dropped
//! connections) land in M1.

#![forbid(unsafe_code)]

use serde_json::json;

#[derive(Debug, thiserror::Error)]
enum MockError {
    #[error("unknown command {0:?}; try --help")]
    UnknownCommand(String),
    #[error("canned response does not match zapi types: {0}")]
    Schema(#[from] serde_json::Error),
}

/// `GET /api/v1/server_settings` for a mock Zulip 13.5 server.
fn server_settings() -> serde_json::Value {
    json!({
        "result": "success",
        "msg": "",
        "zulip_feature_level": 517,
        "zulip_version": "13.5",
        "realm_url": "http://127.0.0.1:9991",
        "realm_name": "Zune Mock",
        "require_email_format_usernames": true,
        "email_auth_enabled": true,
        "external_authentication_methods": []
    })
}

fn run(args: &[String]) -> Result<(), MockError> {
    match args.first().map(String::as_str) {
        None | Some("--help") | Some("-h") => {
            println!("zmock {}", env!("CARGO_PKG_VERSION"));
            println!("usage: zmock check   validate canned responses against zapi types");
            Ok(())
        }
        Some("check") => {
            let settings: zapi::ServerSettings = serde_json::from_value(server_settings())?;
            zapi::check_feature_level(settings.zulip_feature_level).map_err(|e| {
                MockError::Schema(serde_json::Error::io(std::io::Error::other(e.to_string())))
            })?;
            println!(
                "server_settings ok (feature level {})",
                settings.zulip_feature_level
            );
            Ok(())
        }
        Some(other) => Err(MockError::UnknownCommand(other.to_owned())),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(err) = run(&args) {
        eprintln!("zmock: {err}");
        std::process::exit(2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canned_responses_parse() -> Result<(), MockError> {
        run(&["check".to_owned()])
    }
}
