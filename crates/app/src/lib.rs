//! Piluz desktop client wiring: `network -> zsync -> zmodel -> zstore + zui`.
//!
//! This crate owns no SQL, and its only HTTP is the updater's transport
//! ([`ReqwestUpdateTransport`]). [`AppHost`] holds the model, the view projection,
//! the per-Account stores, and the sync supervisors, and the binary runs it as a Rune app.

#![forbid(unsafe_code)]

mod accounts;
mod host;
pub mod mcp;
mod media;
mod sso_controller;
#[cfg(test)]
mod update_channel;
mod update_controller;
mod update_transport;
mod url_scheme;
mod zulip_link;

use std::path::PathBuf;

use url::Url;
use zmodel::AccountId;

pub use host::{APP_TITLE, AppHost, MAIN_WINDOW, UrlOpener, WindowRequest, window_key};
pub use update_transport::{ReqwestUpdateTransport, github_release_redirect_hosts};
pub use url_scheme::{RuneUrlSchemeController, SchemeOwner, UrlSchemeController};

/// What every window shows: [`zui::view`] with the window's focus changes reported to the host,
/// which gates auto-mark-read and notification suppression on them.
pub fn view(host: &AppHost, cx: &mut rune::Cx<AppHost>) -> rune::El {
    zui::view(host, cx).on_window_focus(|host: &mut AppHost, focused: bool, _tx: &mut rune::Tx| {
        host.set_window_focused(focused);
    })
}

/// The release channel this build updates from, set when a release is built. `--version` prints
/// it, and `rune-update` runs that on a downloaded release before installing it. `build.rs` refuses
/// a name `rune-update` does not know.
pub const UPDATE_CHANNEL: &str = match option_env!("PILUZ_UPDATE_CHANNEL") {
    Some(channel) if !channel.is_empty() => channel,
    _ => "stable",
};

/// Environment variable that overrides the data directory.
pub const DATA_DIR_ENV: &str = "PILUZ_DATA_DIR";

/// `PILUZ_DATA_DIR` when set and non-empty, else [`zplatform::default_data_dir`].
pub fn resolve_data_dir() -> Result<PathBuf, zplatform::PlatformError> {
    match std::env::var_os(DATA_DIR_ENV) {
        Some(dir) if !dir.is_empty() => Ok(PathBuf::from(dir)),
        _ => zplatform::default_data_dir(),
    }
}

/// The opaque local ID of the Account `user_id` on `realm_url`: `acct-` and the first 128 bits
/// of a SHA-256 as two groups of 16 hex digits. It never contains the email address, so it can
/// name files and keychain entries. The groups are split because the log redactor takes 32
/// letters and digits in a row for an API key.
///
/// Accounts added before this scheme keep the ID stored in `accounts.json`, so look one up by
/// realm and user before deriving an ID.
pub fn derive_account_id(realm_url: &str, user_id: u64) -> AccountId {
    let hash = zstore::sha256_hex(format!("{realm_url}\n{user_id}").as_bytes());
    AccountId(format!("acct-{}-{}", &hash[..16], &hash[16..32]))
}

/// Whether `url`'s host is the local machine, by the rule `zapi` applies before it sends an
/// API key: `localhost` in any letter case, an address in `127.0.0.0/8`, or `::1`. A
/// `*.localhost` name does not count, since a resolver may send it to another machine.
fn is_loopback_host(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        Some(url::Host::Domain(name)) => name.eq_ignore_ascii_case("localhost"),
        None => false,
    }
}

const URL_UNREADABLE: &str = "Enter the server URL, such as chat.example.com.";
const URL_SCHEME: &str = "The server URL must start with http:// or https://.";
const URL_NO_HOST: &str = "The server URL needs a host name.";
const URL_USERINFO: &str = "The server URL must not contain a user name or password.";

/// Parses a server URL typed into the login form: `https` for any host, or `http` for a
/// loopback host only, with a host name and without embedded credentials. Plain `http` to
/// another machine would send the API key in the clear. Text without a scheme, such as
/// `chat.example.com:8443/zulip`, means `https`. The error text is shown to the user and never
/// repeats the input.
pub fn validate_realm_url(raw: &str) -> Result<Url, String> {
    let raw = raw.trim();
    // `Url` drops or rewrites these instead of refusing them.
    let unsafe_char = |c: char| c.is_control() || c.is_whitespace() || c == '\\';
    if raw.is_empty() || raw.contains(unsafe_char) {
        return Err(URL_UNREADABLE.to_owned());
    }
    let url = if raw.contains("://") {
        Url::parse(raw)
    } else {
        check_bare_authority(raw)?;
        Url::parse(&format!("https://{raw}"))
    }
    .map_err(|_| URL_UNREADABLE.to_owned())?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(URL_SCHEME.to_owned());
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err(URL_NO_HOST.to_owned());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(URL_USERINFO.to_owned());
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

/// Checks the authority of `raw`, a server URL typed without `://`, before `https://` goes in front
/// of it. A colon may only start a port there: `javascript:alert(1)`, `file:/etc/passwd`, and
/// `user:pw@host` would otherwise turn into the name of some host.
fn check_bare_authority(raw: &str) -> Result<(), String> {
    let authority = raw.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() {
        return Err(URL_NO_HOST.to_owned());
    }
    if authority.contains('@') {
        return Err(URL_USERINFO.to_owned());
    }
    let after_host = match authority.strip_prefix('[') {
        // The colons of an IPv6 address are inside its brackets.
        Some(rest) => rest.split_once(']').ok_or(URL_UNREADABLE)?.1,
        None => authority.find(':').map_or("", |colon| &authority[colon..]),
    };
    let is_port =
        |port: &str| (1..=5).contains(&port.len()) && port.bytes().all(|b| b.is_ascii_digit());
    if after_host.is_empty() || after_host.strip_prefix(':').is_some_and(is_port) {
        Ok(())
    } else {
        Err(URL_SCHEME.to_owned())
    }
}

/// Resolves a clicked link against the active Organization and allows only `http` and
/// `https` targets without an embedded user name or password. Returns `None` for
/// `javascript:`, `file:`, `https://user:pw@host/`, and anything unparsable.
pub fn resolve_external_url(raw: &str, realm_url: Option<&str>) -> Option<Url> {
    let before_query = raw.split(['?', '#']).next().unwrap_or_default();
    if before_query.contains('\\') {
        return None;
    }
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

/// Whether `raw` has an ASCII control character, whitespace, or a backslash. `Url` drops or
/// rewrites these instead of refusing them.
fn has_unsafe_url_byte(raw: &str) -> bool {
    raw.bytes()
        .any(|b| b.is_ascii_control() || b.is_ascii_whitespace() || b == b'\\')
}

/// Whether `raw` is `scheme://authority...` as written, before `Url::parse` repairs it: that
/// drops tabs and newlines, reads `\` as `/`, and forgets an empty user name. Refuses ASCII
/// control characters, whitespace, backslashes, and `@` in the authority.
fn is_strict_url_text(raw: &str) -> bool {
    if has_unsafe_url_byte(raw) {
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
    fn only_known_update_channels_build() {
        let check = |value: &str| update_channel::check(Some(value.as_ref()));
        assert_eq!(update_channel::check(None), Ok(()));
        for ok in ["", "stable", "beta", "dev", "local", UPDATE_CHANNEL] {
            assert_eq!(check(ok), Ok(()), "{ok:?}");
        }
        for bad in [
            " ", "nightly", "foo bar", "Stable", "stable ", "beta\n", "other",
        ] {
            let err = check(bad).err().unwrap_or_default();
            assert!(err.contains(&format!("{bad:?}")), "{bad:?}: {err}");
            assert!(err.contains("stable, beta, dev, local"), "{bad:?}: {err}");
        }
    }

    #[test]
    fn account_ids_are_opaque_and_stable() {
        let a = derive_account_id("https://chat.zune.test/", 7);
        assert_eq!(a, derive_account_id("https://chat.zune.test/", 7));
        assert_ne!(a, derive_account_id("https://chat.zune.test/", 8));
        assert!(a.as_str().starts_with("acct-"));
        assert_eq!(a.as_str().len(), "acct-".len() + 16 + 1 + 16);
        assert!(!a.as_str().contains("piluz"));
    }

    /// The first scheme, a 64-bit FNV-1a, gave these two Accounts `acct-fba510c160b81e4b`.
    #[test]
    fn accounts_that_collided_under_the_first_scheme_get_ids_of_their_own() {
        let victim = derive_account_id("https://chat.example.com/", 7);
        let attacker = derive_account_id("https://z0.evil.test/", 1_974_008_762_615_337_117);
        assert_ne!(victim, attacker);
    }

    #[test]
    fn account_ids_survive_log_redaction() {
        for user in 0..200 {
            let id = derive_account_id("https://chat.zune.test/", user);
            let line = format!("could not open the account cache account={id}");
            assert_eq!(zplatform::logging::redact_str(&line), line);
            assert_eq!(zplatform::logging::redact_str(id.as_str()), id.as_str());
        }
    }

    #[test]
    fn realm_urls_are_validated() {
        assert!(validate_realm_url("https://chat.zune.test").is_ok());
        assert!(validate_realm_url(" http://127.0.0.1:9991/ ").is_ok());
        assert!(validate_realm_url("ftp://chat.zune.test").is_err());
        assert!(validate_realm_url("file:///etc/passwd").is_err());
        assert!(validate_realm_url("https://user:pw@chat.zune.test").is_err());
        let err = validate_realm_url("https://owner@chat.zune.test").err();
        assert!(err.is_some_and(|e| !e.contains("owner")));
    }

    #[test]
    fn a_server_url_without_a_scheme_means_https() {
        for (typed, url) in [
            ("famaf.zulipchat.com", "https://famaf.zulipchat.com/"),
            (" chat.example.com/ ", "https://chat.example.com/"),
            ("Chat.Example.COM", "https://chat.example.com/"),
            ("chat.example.com:8443", "https://chat.example.com:8443/"),
            ("chat.example.com/zulip", "https://chat.example.com/zulip"),
            (
                "chat.example.com:8443/a:b",
                "https://chat.example.com:8443/a:b",
            ),
            ("192.0.2.7:443", "https://192.0.2.7/"),
            ("[2001:db8::1]", "https://[2001:db8::1]/"),
            ("[2001:db8::1]:8443", "https://[2001:db8::1]:8443/"),
            ("localhost:9991", "https://localhost:9991/"),
            // What people paste brings its own scheme.
            ("https://chat.example.com", "https://chat.example.com/"),
            ("HTTPS://chat.example.com/", "https://chat.example.com/"),
            ("http://127.0.0.1:9991", "http://127.0.0.1:9991/"),
        ] {
            assert_eq!(
                validate_realm_url(typed).map(String::from).as_deref(),
                Ok(url),
                "{typed:?}"
            );
        }
    }

    #[test]
    fn server_urls_that_name_no_web_server_are_refused_without_repeating_them() {
        for (bad, why) in [
            ("", URL_UNREADABLE),
            (" \n", URL_UNREADABLE),
            ("https://", URL_UNREADABLE),
            ("chat.example.com:8443x", URL_SCHEME),
            ("chat.example.com:", URL_SCHEME),
            ("chat.example.com:123456", URL_SCHEME),
            ("chat.example.com:99999", URL_UNREADABLE),
            ("chat.exa mple.com", URL_UNREADABLE),
            ("chat.example.com/a b", URL_UNREADABLE),
            ("chat.exa\tmple.com", URL_UNREADABLE),
            ("chat.example.com\0", URL_UNREADABLE),
            ("https://chat.exam\nple.com", URL_UNREADABLE),
            ("chat.example.com\\@evil.test", URL_UNREADABLE),
            ("https:\\\\chat.example.com", URL_UNREADABLE),
            ("ftp://chat.example.com", URL_SCHEME),
            ("ftp:chat.example.com", URL_SCHEME),
            ("file:///etc/passwd", URL_SCHEME),
            ("file:/etc/passwd", URL_SCHEME),
            ("https:/chat.example.com", URL_SCHEME),
            ("javascript:alert(1)", URL_SCHEME),
            ("javascript://chat.example.com/%0aalert(1)", URL_SCHEME),
            ("data:text/html,hi", URL_SCHEME),
            ("mailto:a@b", URL_USERINFO),
            ("user:pw@chat.test", URL_USERINFO),
            ("user@chat.test", URL_USERINFO),
            ("@chat.test", URL_USERINFO),
            ("https://user:pw@chat.test", URL_USERINFO),
            ("/etc/passwd", URL_NO_HOST),
            ("//evil.test/x", URL_NO_HOST),
            ("?chat.example.com", URL_NO_HOST),
            ("[::1", URL_UNREADABLE),
            ("[::1]9991", URL_SCHEME),
            ("[::1]:port", URL_SCHEME),
            ("[not-an-address]", URL_UNREADABLE),
        ] {
            assert_eq!(
                validate_realm_url(bad).map(String::from),
                Err(why.to_owned()),
                "{bad:?}"
            );
        }
        for remote in ["http://remote.test", "http://foo.localhost"] {
            let err = validate_realm_url(remote).err().unwrap_or_default();
            assert!(err.starts_with("Use https://"), "{remote}: {err:?}");
            assert!(
                !err.contains("remote.test") && !err.contains("foo"),
                "{err}"
            );
        }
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
            "http://foo.localhost:9991",
            "http://Chat.Dev.LocalHost:8080/",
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

    #[test]
    fn external_urls_allow_a_backslash_only_in_the_query_or_fragment() {
        let realm = Some("https://chat.zune.test/");
        for refused in [
            r"https://zulip.test\sekret",
            r"https://zulip.test/a\b?q=1",
            r"\\evil.test\x",
            r"/user_uploads\1/a.png",
        ] {
            assert!(resolve_external_url(refused, realm).is_none(), "{refused}");
        }
        for allowed in [
            r"https://regex101.com/?regex=\d+",
            r"https://regex101.com/#\d+",
        ] {
            assert_eq!(
                resolve_external_url(allowed, realm).map(String::from),
                Some(allowed.to_owned())
            );
        }
    }
}
