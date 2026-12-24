//! Realm URL normalization and resolution of URLs the server reports relative to it.
//!
//! Built without the `client` feature, because `zmodel` resolves custom emoji URLs.

use url::Url;

use crate::ApiError;
use crate::sso::is_loopback_host;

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
    if !url.username().is_empty() || url.password().is_some() {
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

/// Resolves `url`, as sent by the server, against the Organization URL `realm`.
///
/// Returns `None` if `url` is empty or holds `\` or a control character, if either URL does not
/// parse, or if the result carries a username or password. The result is `https`, or `http` on
/// a loopback host.
pub fn resolve_realm_url(realm: &str, url: &str) -> Option<String> {
    if url.is_empty() || url.contains(|c: char| c == '\\' || c.is_control()) {
        return None;
    }
    let realm = normalize_realm_url(Url::parse(realm).ok()?).ok()?;
    let target = realm.join(url).ok()?;
    if !target.username().is_empty() || target.password().is_some() {
        return None;
    }
    match target.scheme() {
        "https" => {}
        "http" if is_loopback_host(&target) => {}
        _ => return None,
    }
    Some(target.into())
}

#[cfg(test)]
mod tests {
    use super::*;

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
        ] {
            assert_eq!(resolve_realm_url(realm, url).as_deref(), Some(want));
        }
    }

    #[test]
    fn refuses_unsafe_urls() {
        for bad in [
            "",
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
}
