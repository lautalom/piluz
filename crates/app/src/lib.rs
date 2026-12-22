//! Piluz desktop client wiring: `network -> zsync -> zmodel -> zstore + zui`.
//!
//! This crate owns no SQL, and its only HTTP is the updater's transport
//! ([`ReqwestUpdateTransport`]). [`AppHost`] holds the model, the view projection,
//! the per-Account stores, and the sync supervisors, and the binary runs it as a Rune app.

#![forbid(unsafe_code)]

mod host;
mod update_transport;
mod url_scheme;

use std::path::PathBuf;

use url::Url;
use zmodel::AccountId;

pub use host::{AppHost, UrlOpener};
pub use update_transport::ReqwestUpdateTransport;
pub use url_scheme::{RuneUrlSchemeController, SchemeOwner, UrlSchemeController};

/// The main window: [`zui::view`] with the window's focus changes reported to the host,
/// which gates auto-mark-read and notification suppression on them.
pub fn view(host: &AppHost, cx: &mut rune::Cx<AppHost>) -> rune::El {
    zui::view(host, cx).on_window_focus(|host: &mut AppHost, focused: bool, _tx: &mut rune::Tx| {
        host.set_window_focused(focused);
    })
}

/// Environment variable that overrides the data directory.
pub const DATA_DIR_ENV: &str = "PILUZ_DATA_DIR";

/// `PILUZ_DATA_DIR` when set and non-empty, else [`zplatform::default_data_dir`].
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

/// Whether `url`'s host is the local machine: `localhost`, a `*.localhost` name, an address in
/// `127.0.0.0/8`, or `::1`. Names compare case-insensitively.
fn is_loopback_host(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        Some(url::Host::Domain(name)) => {
            let name = name.strip_suffix('.').unwrap_or(name).to_ascii_lowercase();
            name == "localhost" || name.ends_with(".localhost")
        }
        None => false,
    }
}

/// Parses a server URL typed into the login form: `https` for any host, or `http` for a
/// loopback host only, with a host name and without embedded credentials. Plain `http` to
/// another machine would send the API key in the clear. The error text is shown to the user
/// and never repeats the input.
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
    if url.scheme() == "http" && !is_loopback_host(&url) {
        return Err(
            "Use https:// for this server. Plain http:// is only allowed for a server on \
             this computer, because it would send your API key unencrypted."
                .to_owned(),
        );
    }
    Ok(url)
}

/// Resolves a clicked link against the active Organization and allows only `http` and
/// `https` targets without an embedded user name or password. Returns `None` for
/// `javascript:`, `file:`, `https://user:pw@host/`, and anything unparsable.
pub fn resolve_external_url(raw: &str, realm_url: Option<&str>) -> Option<Url> {
    let url = match Url::parse(raw) {
        Ok(url) => url,
        Err(url::ParseError::RelativeUrlWithoutBase) => {
            Url::parse(realm_url?).ok()?.join(raw).ok()?
        }
        Err(_) => return None,
    };
    let allowed = matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none();
    allowed.then_some(url)
}

/// Whether `raw` is `scheme://authority...` as written, before `Url::parse` repairs it: that
/// drops tabs and newlines, reads `\` as `/`, and forgets an empty user name. Refuses ASCII
/// control characters, whitespace, backslashes, and `@` in the authority.
fn is_strict_url_text(raw: &str) -> bool {
    if raw
        .bytes()
        .any(|b| b.is_ascii_control() || b.is_ascii_whitespace() || b == b'\\')
    {
        return false;
    }
    let Some((_, rest)) = raw.split_once("://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    !authority.is_empty() && !authority.contains('@')
}

/// The release notes URL when it is safe to open: `https` with a host and without an embedded
/// user name or password, written without anything a browser could read differently.
pub fn resolve_update_notes_url(raw: &str) -> Option<Url> {
    if !is_strict_url_text(raw) {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    let allowed = url.scheme() == "https"
        && url.host_str().is_some_and(|h| !h.is_empty())
        && url.username().is_empty()
        && url.password().is_none();
    allowed.then_some(url)
}

/// URLs [`is_strict_url_text`] refuses. `Url::parse` accepts all but the empty ones.
#[cfg(test)]
const MALFORMED_URLS: [&str; 16] = [
    "",
    " ",
    " https://host.test/notes",
    "https://host.test/notes\n",
    "https://host.test/no\rtes",
    "https://host.test/no\ntes",
    "https://host.test/no\ttes",
    "https://host.test/no tes",
    "https://host.test/no\u{7f}tes",
    "https://host.test\\@evil.test/notes",
    "https:\\\\host.test\\notes",
    "https://@host/notes",
    "https://:@host/notes",
    "https://@host?notes",
    "https:@host/notes",
    "https:///@host/notes",
];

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
        assert!(!a.as_str().contains("piluz"));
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
    fn release_notes_urls_are_refused_when_the_parser_would_repair_them() {
        for ok in [
            "https://piluz.zune.test/notes",
            "https://piluz.zune.test:8443/notes/@piluz?by=a@b#c@d",
        ] {
            assert_eq!(
                resolve_update_notes_url(ok).map(String::from).as_deref(),
                Some(ok)
            );
        }
        for bad in MALFORMED_URLS {
            assert_eq!(resolve_update_notes_url(bad), None, "{bad:?}");
        }
        assert_eq!(resolve_update_notes_url("http://piluz.zune.test/"), None);
    }

    #[test]
    fn plain_http_is_limited_to_loopback_hosts() {
        for ok in [
            "http://127.0.0.1:9991/",
            "http://127.8.9.10/",
            "http://[::1]:9991/",
            "http://localhost:9991",
            "http://LOCALHOST/",
            "http://zulip.localhost/",
            "http://Chat.Dev.LocalHost:8080/",
            "https://chat.zune.test",
            "https://192.0.2.7/",
        ] {
            assert!(validate_realm_url(ok).is_ok(), "{ok} refused");
        }
        for bad in [
            "http://chat.zune.test",
            "http://192.0.2.7/",
            "http://[2001:db8::1]/",
            "http://localhost.evil.test/",
            "http://notlocalhost/",
            "http://128.0.0.1/",
        ] {
            let err = validate_realm_url(bad).err().unwrap_or_default();
            assert!(err.contains("https://"), "{bad}: {err:?}");
            let host = Url::parse(bad)
                .ok()
                .and_then(|u| u.host_str().map(str::to_owned));
            assert!(
                host.is_some_and(|h| !err.contains(h.as_str())),
                "{bad}: error repeats the host"
            );
        }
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

    #[test]
    fn external_urls_with_credentials_are_refused() {
        let realm = Some("https://chat.zune.test/");
        assert!(resolve_external_url("https://user:pw@zulip.com/", realm).is_none());
        assert!(resolve_external_url("https://user@zulip.com/", realm).is_none());
        assert!(resolve_external_url("http://:pw@zulip.com/", realm).is_none());
        assert!(resolve_external_url("//user@evil.test/x", realm).is_none());
        assert!(resolve_external_url("https://zulip.com/@user", realm).is_some());
    }
}
