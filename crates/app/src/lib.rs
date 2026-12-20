//! Zune desktop client wiring: `network -> zsync -> zmodel -> zstore + zui`.
//!
//! This crate owns no SQL or HTTP of its own. [`AppHost`] holds the model, the view projection,
//! the per-Account stores, and the sync supervisors, and the binary runs it as a Rune app.

#![forbid(unsafe_code)]

mod host;

use std::path::PathBuf;

use url::Url;
use zmodel::AccountId;

pub use host::AppHost;

/// Environment variable that overrides the data directory.
pub const DATA_DIR_ENV: &str = "ZUNE_DATA_DIR";

/// `ZUNE_DATA_DIR` when set and non-empty, else [`zplatform::default_data_dir`].
pub fn resolve_data_dir() -> Result<PathBuf, zplatform::PlatformError> {
    match std::env::var_os(DATA_DIR_ENV) {
        Some(dir) if !dir.is_empty() => Ok(PathBuf::from(dir)),
        _ => zplatform::default_data_dir(),
    }
}

/// FNV-1a, 64-bit.
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// The opaque local ID of the Account `user_id` on `realm_url`: `acct-<16 hex digits>`. It
/// never contains the email address, so it can name files and keychain entries.
pub fn derive_account_id(realm_url: &str, user_id: u64) -> AccountId {
    let input = format!("{realm_url}\n{user_id}");
    AccountId(format!("acct-{:016x}", fnv1a(input.as_bytes())))
}

/// Parses a server URL typed into the login form: `http` or `https`, with a host, and without
/// embedded credentials. The error text is shown to the user and never repeats the input.
pub fn validate_realm_url(raw: &str) -> Result<Url, String> {
    let url = Url::parse(raw.trim())
        .map_err(|_| "Enter the full server URL, such as https://chat.example.com.".to_owned())?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("The server URL must start with http:// or https://.".to_owned());
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err("The server URL needs a host name.".to_owned());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("The server URL must not contain a user name or password.".to_owned());
    }
    Ok(url)
}

/// Resolves a clicked link against the active Organization and allows only `http` and
/// `https` targets. Returns `None` for `javascript:`, `file:`, and anything unparsable.
pub fn resolve_external_url(raw: &str, realm_url: Option<&str>) -> Option<Url> {
    let url = match Url::parse(raw) {
        Ok(url) => url,
        Err(url::ParseError::RelativeUrlWithoutBase) => {
            Url::parse(realm_url?).ok()?.join(raw).ok()?
        }
        Err(_) => return None,
    };
    matches!(url.scheme(), "http" | "https").then_some(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_ids_are_opaque_and_stable() {
        let a = derive_account_id("https://chat.zune.test/", 7);
        assert_eq!(a, derive_account_id("https://chat.zune.test/", 7));
        assert_ne!(a, derive_account_id("https://chat.zune.test/", 8));
        assert!(a.as_str().starts_with("acct-"));
        assert_eq!(a.as_str().len(), 21);
        assert!(!a.as_str().contains("zune"));
    }

    #[test]
    fn realm_urls_are_validated() {
        assert!(validate_realm_url("https://chat.zune.test").is_ok());
        assert!(validate_realm_url(" http://127.0.0.1:9991/ ").is_ok());
        assert!(validate_realm_url("chat.zune.test").is_err());
        assert!(validate_realm_url("ftp://chat.zune.test").is_err());
        assert!(validate_realm_url("file:///etc/passwd").is_err());
        assert!(validate_realm_url("https://user:pw@chat.zune.test").is_err());
        let err = validate_realm_url("https://owner@chat.zune.test").err();
        assert!(err.is_some_and(|e| !e.contains("owner")));
    }

    #[test]
    fn external_urls_allow_only_http() {
        let realm = Some("https://chat.zune.test/");
        assert_eq!(
            resolve_external_url("/user_uploads/1/a.png", realm).map(String::from),
            Some("https://chat.zune.test/user_uploads/1/a.png".to_owned())
        );
        assert!(resolve_external_url("https://zulip.com/", None).is_some());
        assert!(resolve_external_url("javascript:alert(1)", realm).is_none());
        assert!(resolve_external_url("file:///etc/passwd", realm).is_none());
        assert!(resolve_external_url("/relative", None).is_none());
    }
}
