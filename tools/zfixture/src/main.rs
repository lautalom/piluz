//! Records traffic from a disposable docker-zulip server and scrubs it into test fixtures.
//!
//! `zfixture record` runs against `ghcr.io/zulip/zulip-server:13.5-0` started by
//! `docker/zulip/seed.sh`. It refuses every host except loopback, so it can never reach a real
//! Organization.

#![forbid(unsafe_code)]

mod guard;
mod http;
mod record;
mod scrub;

use std::path::PathBuf;

use serde_json::Value;
use zapi::SecretString;

#[derive(Debug, thiserror::Error)]
pub(crate) enum FixtureError {
    #[error("unknown command {0:?}; try --help")]
    UnknownCommand(String),
    #[error("invalid JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("refused: {0}")]
    Refused(String),
    #[error("http: {0}")]
    Http(String),
    #[error("usage: {0}")]
    Usage(String),
}

const USAGE: &str = "usage:\n  zfixture scrub < response.json > fixture.json\n  zfixture record --realm-url <http://localhost-url> --alice-email <email> --alice-password <pw> \\\n                  --bob-email <email> --bob-password <pw> --out <dir>\n\nrecord only talks to localhost, *.localhost, 127.0.0.1 and ::1.";

fn flag(args: &[String], name: &str, env: &str) -> Result<String, FixtureError> {
    let from_args = args
        .iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1).cloned());
    from_args
        .or_else(|| std::env::var(env).ok().filter(|v| !v.is_empty()))
        .ok_or_else(|| FixtureError::Usage(format!("missing {name} (or {env})")))
}

fn run(args: &[String]) -> Result<(), FixtureError> {
    match args.first().map(String::as_str) {
        None | Some("--help") | Some("-h") => {
            println!(
                "zfixture {} (minimum feature level {})",
                env!("CARGO_PKG_VERSION"),
                zapi::MIN_FEATURE_LEVEL
            );
            println!("{USAGE}");
            Ok(())
        }
        Some("scrub") => {
            let mut value: Value = serde_json::from_reader(std::io::stdin().lock())?;
            scrub::scrub(&mut value);
            serde_json::to_writer_pretty(std::io::stdout().lock(), &value)?;
            println!();
            Ok(())
        }
        Some("record") => {
            let rest = &args[1..];
            let out = PathBuf::from(flag(rest, "--out", "ZUNE_FIXTURE_OUT")?);
            record::record(&record::RecordArgs {
                realm_url: flag(rest, "--realm-url", "ZUNE_REALM_URL")?,
                alice_email: flag(rest, "--alice-email", "ZUNE_ALICE_EMAIL")?,
                alice_password: SecretString::new(flag(
                    rest,
                    "--alice-password",
                    "ZUNE_ALICE_PASSWORD",
                )?),
                bob_email: flag(rest, "--bob-email", "ZUNE_BOB_EMAIL")?,
                bob_password: SecretString::new(flag(rest, "--bob-password", "ZUNE_BOB_PASSWORD")?),
                out,
            })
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
mod fixture_tests;
