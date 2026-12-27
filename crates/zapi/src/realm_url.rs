//! Realm URL normalization and resolution of URLs the server reports relative to it.
//!
//! Built without the `client` feature, because `zmodel` resolves custom emoji URLs.

use url::Url;

use crate::ApiError;
use crate::sso::is_loopback_host;

pub(crate) fn has_userinfo(url: &Url) -> bool {
    !url.username().is_empty() || url.password().is_some()
}

/// Requires `https`, or `http` for a loopback host (a local development server), drops query
/// and fragment, and ensures a trailing slash so `join` keeps any path prefix the Organization
/// is served under.
pub(crate) fn normalize_realm_url(mut url: Url) -> Result<Url, ApiError> {
    if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
        return Err(ApiError::InvalidUrl(
            "realm URL must be http(s) with a host".to_owned(),
        ));
    }
    if url.scheme() == "http" && !is_loopback_host(&url) {
        return Err(ApiError::InvalidUrl(
            "realm URL must use https unless the host is loopback".to_owned(),
        ));
    }
    if has_userinfo(&url) {
        return Err(ApiError::InvalidUrl(
            "realm URL must not embed credentials".to_owned(),
        ));
    }
    url.set_query(None);
    url.set_fragment(None);
    if !url.path().ends_with('/') {
        let path = format!("{}/", url.path());
        url.set_path(&path);
    }
    Ok(url)
}

/// False for text that URL parsing would silently change or that no server should send: empty
/// or padded with whitespace, or holding `\` or a control character.
pub(crate) fn is_clean_url_text(url: &str) -> bool {
    !url.trim().is_empty()
        && url == url.trim()
        && !url.contains(|c: char| c == '\\' || c.is_control())
}

/// Parses and normalizes an Organization base URL once so many relative URLs can be resolved
/// against it via [`resolve_realm_url_with_base`].
pub fn parse_realm_url(realm: &str) -> Option<Url> {
    normalize_realm_url(Url::parse(realm).ok()?).ok()
}

/// Resolves `url`, as sent by the server, against an already-normalized Organization base `realm`.
pub fn resolve_realm_url_with_base(realm: &Url, url: &str) -> Option<String> {
    if !is_clean_url_text(url) {
        return None;
    }
    let target = realm.join(url).ok()?;
    if has_userinfo(&target) {
        return None;
    }
    match target.scheme() {
        "https" => {}
        "http"
            if realm.scheme() == "http" && is_loopback_host(realm) && is_loopback_host(&target) => {
        }
        _ => return None,
    }
    Some(target.into())
}

/// Resolves `url`, as sent by the server, against the Organization URL `realm`.
///
/// Returns `None` if `url` is empty, has whitespace around it, or holds `\` or a control
/// character, if either URL does not parse, or if the result carries a username or password. The
/// result is `https`, or `http` when both the realm and the result are `http` on loopback hosts.
pub fn resolve_realm_url(realm: &str, url: &str) -> Option<String> {
    let base = parse_realm_url(realm)?;
    resolve_realm_url_with_base(&base, url)
}

/// Whether `url` names `gravatar.com` or a host below it. A URL relative to the Organization, and
/// text that is no URL, does not.
pub fn is_gravatar_url(url: &str) -> bool {
    // The base gives a URL that starts with `//` its scheme. Its host cannot match.
    let host = Url::parse("https://realm.invalid/")
        .and_then(|base| base.join(url))
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned));
    host.is_some_and(|host| {
        let host = host.trim_end_matches('.');
        host == "gravatar.com" || host.ends_with(".gravatar.com")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gravatar_is_told_by_host() {
        for yes in [
            "https://secure.gravatar.com/avatar/ab?d=identicon",
            "https://gravatar.com/avatar/ab",
            "//www.Gravatar.com/avatar/ab",
            "HTTPS://user@secure.GRAVATAR.com.:443/avatar",
        ] {
            assert!(is_gravatar_url(yes), "{yes}");
        }
        for no in [
            "/user_avatars/2/realm/icon.png",
            "https://notgravatar.com/a.png",
            "https://gravatar.com.zune.test/a.png",
            "https://chat.zune.test/?u=https://gravatar.com/a",
            "gravatar.com/a.png",
            "",
        ] {
            assert!(!is_gravatar_url(no), "{no}");
        }
    }

    #[test]
    fn resolves_relative_and_absolute_urls() {
        for (realm, url, want) in [
            (
                "https://chat.zune.test",
                "/user_avatars/2/emoji/images/1.png",
                "https://chat.zune.test/user_avatars/2/emoji/images/1.png",
            ),
            (
                "https://zune.test/chat",
                "user_avatars/1.png",
                "https://zune.test/chat/user_avatars/1.png",
            ),
            (
                "https://chat.zune.test",
                "https://cdn.zune.test/1.png?v=2",
                "https://cdn.zune.test/1.png?v=2",
            ),
            (
                "http://127.0.0.1:9991/",
                "/1.png",
                "http://127.0.0.1:9991/1.png",
            ),
            (
                "http://127.0.0.1:9991/",
                "http://localhost/1.png",
                "http://localhost/1.png",
            ),
        ] {
            assert_eq!(resolve_realm_url(realm, url).as_deref(), Some(want));
        }
    }

    #[test]
    fn refuses_unsafe_urls() {
        for bad in [
            "",
            "   ",
            " https://cdn.zune.test/1.png ",
            "/1.png ",
            "http://127.0.0.1:9991/1.png",
            "http://localhost/1.png",
            "\\\\evil.test\\1.png",
            "/1\n.png",
            "/1\u{7f}.png",
            "http://cdn.zune.test/1.png",
            "https://user@cdn.zune.test/1.png",
            "https://:pass@cdn.zune.test/1.png",
            "file:///etc/passwd",
            "data:image/png;base64,AAAA",
            "javascript:alert(1)",
        ] {
            assert_eq!(
                resolve_realm_url("https://chat.zune.test", bad),
                None,
                "{bad:?}"
            );
        }
        for bad_realm in [
            "",
            "not a url",
            "http://chat.zune.test",
            "https://u:p@zune.test",
        ] {
            assert_eq!(resolve_realm_url(bad_realm, "/1.png"), None, "{bad_realm}");
        }
    }

    #[test]
    fn loopback_http_realm_refuses_non_loopback_http_and_scheme_relative_hosts() {
        let realm = "http://127.0.0.1:9991";
        for bad in [
            "http://evil.test/1.png",
            "http://foo.localhost/1.png",
            "//evil.test/1.png",
            "http://user:pass@127.0.0.1:9991/1.png",
        ] {
            assert_eq!(resolve_realm_url(realm, bad), None, "{bad:?}");
        }
        assert_eq!(
            resolve_realm_url(realm, "https://cdn.zune.test/1.png").as_deref(),
            Some("https://cdn.zune.test/1.png")
        );
        assert_eq!(
            resolve_realm_url(realm, "/user_uploads/1/a.png").as_deref(),
            Some("http://127.0.0.1:9991/user_uploads/1/a.png")
        );
    }
}
