//! Opening web links in the system browser.
//!
//! Only Windows opens links here, through `ShellExecuteW`. On Unix the app starts `open` or
//! `xdg-open` itself.

use url::Url;

use crate::PlatformError;

/// Opens an `http` or `https` link in the default browser.
///
/// Anything else is refused: other schemes, an empty string, whitespace, control characters, links
/// without a host, and links with userinfo (`user@` or `user:password@`). On Windows the link goes
/// to `ShellExecuteW` as one argument, so no shell parses it. Other systems return
/// [`PlatformError::Unavailable`] for a link that passes the checks. No error contains any part of
/// `url`.
pub fn open_external_url(url: &str) -> Result<(), PlatformError> {
    open(&check(url)?)
}

fn check(url: &str) -> Result<Url, PlatformError> {
    let refused = |why: &str| PlatformError::Backend(format!("external link refused: {why}"));
    if url.is_empty() {
        return Err(refused("it is empty"));
    }
    // `Url::parse` drops tabs, newlines, and surrounding whitespace, so look before it does.
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(refused("it has whitespace or control characters"));
    }
    if url.contains('\\') {
        return Err(refused("it has a backslash"));
    }
    let parsed = Url::parse(url).map_err(|_| refused("it is not a valid URL"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(refused("only http and https links open"));
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err(refused("it has no host"));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(refused("it has userinfo"));
    }
    Ok(parsed)
}

#[cfg(target_os = "windows")]
fn open(url: &Url) -> Result<(), PlatformError> {
    rune_shell::open_url::open(url.as_str())
        .map_err(|_| PlatformError::Backend("could not open external link".into()))
}

#[cfg(not(target_os = "windows"))]
fn open(_url: &Url) -> Result<(), PlatformError> {
    Err(PlatformError::Unavailable(
        "external URL opener handled by host on Unix",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsafe_links_are_refused_without_repeating_them() {
        for (url, leaks) in [
            ("", &[][..]),
            (" ", &[]),
            ("javascript:alert(1)", &["javascript", "alert"]),
            ("file:///etc/passwd", &["file:", "passwd"]),
            ("cmd:/c calc", &["cmd", "calc"]),
            ("cmd:/c%20calc", &["cmd", "calc"]),
            ("data:text/html,sekret", &["data", "sekret"]),
            ("mailto:sekret@zune.test", &["mailto", "sekret"]),
            ("ms-settings:sekret", &["ms-settings", "sekret"]),
            ("C:\\Windows\\sekret.exe", &["Windows", "sekret"]),
            ("\\\\sekret\\share", &["sekret", "share"]),
            ("/sekret", &["sekret"]),
            ("https://", &["https://"]),
            ("https://sekret.test/a b", &["sekret"]),
            (" https://sekret.test/", &["sekret"]),
            ("https://sekret.test/\n", &["sekret"]),
            ("https://sekret.test/\0", &["sekret"]),
            ("https://sekret.test/\u{7f}", &["sekret"]),
            ("https://sekret.test/\u{a0}x", &["sekret"]),
            ("java\tscript:alert(1)", &["script", "alert"]),
            ("https://sekret.test:99999/", &["sekret", "99999"]),
            // Not a bare "user", which the refusal itself contains.
            (
                "https://user:sekret@zulip.test/",
                &["sekret", "user:", "user@", "zulip"],
            ),
            (
                "https://user@zulip.test/",
                &["sekret", "user:", "user@", "zulip"],
            ),
        ] {
            let Err(err) = open_external_url(url) else {
                panic!("{url:?} was not refused");
            };
            assert!(matches!(err, PlatformError::Backend(_)), "{url:?}: {err:?}");
            let shown = format!("{err} {err:?}");
            assert!(shown.contains("external link refused"), "{url:?}: {shown}");
            for leak in leaks {
                assert!(!shown.contains(leak), "{leak} leaked in {shown}");
            }
        }
    }

    #[test]
    fn web_links_pass_the_check() -> Result<(), PlatformError> {
        for url in [
            "https://zulip.com/",
            "http://127.0.0.1:9991/accounts/login/social/github?mobile_flow_otp=00",
            "https://chat.zune.test/user_uploads/1/a.png?x=1&y=%20#top",
        ] {
            assert_eq!(check(url)?.as_str(), url);
        }
        Ok(())
    }

    #[test]
    fn password_only_userinfo_backslash_and_ipv6_cases() -> Result<(), PlatformError> {
        for bad in ["https://:sekret@zulip.test/", "https://zulip.test\\sekret"] {
            let Err(err) = open_external_url(bad) else {
                panic!("{bad:?} was not refused");
            };
            assert!(matches!(err, PlatformError::Backend(_)), "{bad:?}: {err:?}");
            assert!(!format!("{err} {err:?}").contains("sekret"), "{err:?}");
        }
        assert_eq!(check("http://[::1]:8080/")?.as_str(), "http://[::1]:8080/");
        Ok(())
    }

    /// Opening for real would start a browser, so only the systems that never do run this.
    #[cfg(not(target_os = "windows"))]
    #[test]
    fn only_windows_opens_links_here() {
        assert!(matches!(
            open_external_url("https://sekret.test/"),
            Err(PlatformError::Unavailable(m)) if !m.contains("sekret")
        ));
    }
}
