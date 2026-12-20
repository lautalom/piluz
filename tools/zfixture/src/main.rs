//! Records traffic from a disposable docker-zulip server and scrubs it into test fixtures.
//!
//! M0 ships the crate skeleton and the scrubber. Recording against
//! `ghcr.io/zulip/zulip-server:13.5-0` lands in M1. Never point this tool at a real
//! Organization.

#![forbid(unsafe_code)]

use serde_json::Value;

/// JSON keys whose values are replaced before a fixture is written.
const SCRUBBED_KEYS: &[&str] = &[
    "api_key",
    "email",
    "delivery_email",
    "sender_email",
    "otp_encrypted_api_key",
    "mobile_flow_otp",
    "password",
];

#[derive(Debug, thiserror::Error)]
enum FixtureError {
    #[error("unknown command {0:?}; try --help")]
    UnknownCommand(String),
    #[error("invalid JSON on stdin: {0}")]
    Json(#[from] serde_json::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

/// Replaces scrubbed keys anywhere in `value` with `"[SCRUBBED]"`.
fn scrub(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, v) in map.iter_mut() {
                if SCRUBBED_KEYS.contains(&key.as_str()) {
                    *v = Value::String("[SCRUBBED]".to_owned());
                } else {
                    scrub(v);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(scrub),
        _ => {}
    }
}

fn run(args: &[String]) -> Result<(), FixtureError> {
    match args.first().map(String::as_str) {
        None | Some("--help") | Some("-h") => {
            println!(
                "zfixture {} (minimum feature level {})",
                env!("CARGO_PKG_VERSION"),
                zapi::MIN_FEATURE_LEVEL
            );
            println!("usage: zfixture scrub < response.json > fixture.json");
            Ok(())
        }
        Some("scrub") => {
            let mut value: Value = serde_json::from_reader(std::io::stdin().lock())?;
            scrub(&mut value);
            serde_json::to_writer_pretty(std::io::stdout().lock(), &value)?;
            println!();
            Ok(())
        }
        Some(other) => Err(FixtureError::UnknownCommand(other.to_owned())),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(err) = run(&args) {
        eprintln!("zfixture: {err}");
        std::process::exit(2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrubs_nested_secrets() {
        let mut v = serde_json::json!({
            "api_key": "k", "messages": [{"sender_email": "a@b.test", "content": "<p>x</p>"}]
        });
        scrub(&mut v);
        assert_eq!(v["api_key"], "[SCRUBBED]");
        assert_eq!(v["messages"][0]["sender_email"], "[SCRUBBED]");
        assert_eq!(v["messages"][0]["content"], "<p>x</p>");
    }
}
