//! `zmock` command line: `check` validates canned responses, `serve` runs the mock server.

#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::path::PathBuf;

use zmock::{Fixtures, MockConfig, MockError, MockServer};

const USAGE: &str = "\
usage:
  zmock check [--feature-level N] [--fixtures DIR]
      validate canned responses (and fixtures) against zapi types
  zmock serve [--addr 127.0.0.1:9991] [--feature-level 517] [--fixtures DIR]
              [--username U] [--password P] [--api-key K]
      run the mock server until Ctrl-C
feature levels: 517 = Zulip 13.5, 277 = 9.0 (floor), 237 = 8.0 (unsupported)";

fn parse(args: &[String]) -> Result<MockConfig, MockError> {
    let mut config = MockConfig::new(517);
    config.addr = SocketAddr::from(([127, 0, 0, 1], 9991));
    let mut fixtures_dir: Option<PathBuf> = None;
    let mut iter = args.iter();
    while let Some(flag) = iter.next() {
        let mut value = || {
            iter.next()
                .cloned()
                .ok_or_else(|| MockError::Usage(format!("{flag} needs a value")))
        };
        match flag.as_str() {
            "--addr" => {
                config.addr = value()?
                    .parse()
                    .map_err(|_| MockError::Usage("--addr must be host:port".to_owned()))?;
            }
            "--feature-level" => {
                config.feature_level = value()?
                    .parse()
                    .map_err(|_| MockError::Usage("--feature-level must be a number".to_owned()))?;
                config.version = match config.feature_level {
                    ..=237 => "8.0",
                    238..=277 => "9.0",
                    _ => "13.5",
                }
                .to_owned();
            }
            "--fixtures" => fixtures_dir = Some(PathBuf::from(value()?)),
            "--username" => config.username = value()?,
            "--password" => config.password = value()?,
            "--api-key" => config.api_key = value()?,
            other => return Err(MockError::Usage(format!("unknown flag {other:?}"))),
        }
    }
    if let Some(dir) = fixtures_dir {
        config.fixtures = Fixtures::load_dir(&dir)?;
    }
    Ok(config)
}

async fn run(args: &[String]) -> Result<(), MockError> {
    match args.first().map(String::as_str) {
        None | Some("--help" | "-h") => {
            println!("zmock {}\n{USAGE}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some("check") => {
            let config = parse(&args[1..])?;
            for line in zmock::check(&config)? {
                println!("{line}");
            }
            Ok(())
        }
        Some("serve") => {
            let config = parse(&args[1..])?;
            let level = config.feature_level;
            let server = MockServer::spawn(config).await?;
            println!(
                "zmock listening on http://{} (feature level {level}); Ctrl-C to stop",
                server.addr()
            );
            tokio::signal::ctrl_c()
                .await
                .map_err(|e| MockError::Io(format!("signal: {}", e.kind())))?;
            server.shutdown().await;
            Ok(())
        }
        Some(other) => Err(MockError::UnknownCommand(other.to_owned())),
    }
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(err) = run(&args).await {
        eprintln!("zmock: {err}");
        std::process::exit(2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn check_passes_on_canned_responses() -> Result<(), MockError> {
        run(&["check".to_owned()]).await
    }

    #[test]
    fn parses_flags() -> Result<(), MockError> {
        let args: Vec<String> = ["--addr", "127.0.0.1:1234", "--feature-level", "277"]
            .map(str::to_owned)
            .to_vec();
        let config = parse(&args)?;
        assert_eq!(config.addr.port(), 1234);
        assert_eq!(config.feature_level, 277);
        assert!(parse(&["--bogus".to_owned()]).is_err());
        Ok(())
    }
}
