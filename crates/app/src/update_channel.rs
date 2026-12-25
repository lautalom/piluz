//! The release channels a build may name in `PILUZ_UPDATE_CHANNEL`. `build.rs` includes this file
//! too, so it may only use `std`.

use std::ffi::OsStr;

/// The names `rune_update::model::BuildChannel::parse` knows. `zplatform` never installs a release
/// into a build of any other channel.
const CHANNELS: [&str; 4] = ["stable", "beta", "dev", "local"];

/// Checks the value of `PILUZ_UPDATE_CHANNEL`. Unset and empty both mean `stable`.
pub fn check(value: Option<&OsStr>) -> Result<(), String> {
    match value {
        None => Ok(()),
        Some(value) if value.is_empty() || CHANNELS.iter().any(|c| value == *c) => Ok(()),
        Some(value) => Err(format!(
            "PILUZ_UPDATE_CHANNEL is {value:?}, but must be one of {}",
            CHANNELS.join(", ")
        )),
    }
}
