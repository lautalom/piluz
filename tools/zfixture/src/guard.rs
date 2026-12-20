//! The loopback-only safety guard. `zfixture record` never talks to a real Organization.

use crate::FixtureError;

/// A realm URL that passed [`parse_loopback_realm`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RealmTarget {
    /// Host without brackets, as written.
    pub host: String,
    pub port: u16,
    /// The `Host` header value, which Zulip uses to pick the realm.
    pub host_header: String,
    /// Path prefix without a trailing slash; empty for the root.
    pub base_path: String,
}

impl RealmTarget {
    /// Address to connect to. Names under `.localhost` always map to 127.0.0.1.
    pub fn connect_addr(&self) -> String {
        if self.host == "::1" {
            format!("[::1]:{}", self.port)
        } else {
            format!("127.0.0.1:{}", self.port)
        }
    }
}

fn is_loopback_host(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    h == "localhost" || h.ends_with(".localhost") || h == "127.0.0.1" || h == "::1"
}

/// Accepts only `http://` URLs whose host is `localhost`, `*.localhost`, `127.0.0.1` or `::1`.
pub fn parse_loopback_realm(raw: &str) -> Result<RealmTarget, FixtureError> {
    let refuse = |why: &str| FixtureError::Refused(format!("{why} (realm URL {raw:?})"));
    let rest = raw
        .strip_prefix("http://")
        .ok_or_else(|| refuse("only http:// loopback realms are allowed"))?;
    let (authority, path) = match rest.find(['/', '?', '#']) {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    if authority.contains('@') {
        return Err(refuse("credentials in the URL are not allowed"));
    }
    let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
        let (h, after) = bracketed
            .split_once(']')
            .ok_or_else(|| refuse("malformed IPv6 host"))?;
        let port = match after.strip_prefix(':') {
            Some(p) => Some(p),
            None if after.is_empty() => None,
            None => return Err(refuse("malformed authority")),
        };
        (h, port)
    } else {
        match authority.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (authority, None),
        }
    };
    if !is_loopback_host(host) {
        return Err(refuse("host is not a loopback address"));
    }
    let port = match port {
        Some(p) => p.parse::<u16>().map_err(|_| refuse("invalid port"))?,
        None => 80,
    };
    let base_path = path
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .trim_end_matches('/')
        .to_owned();
    Ok(RealmTarget {
        host: host.to_owned(),
        port,
        host_header: authority.to_owned(),
        base_path,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_loopback_hosts() {
        for ok in [
            "http://localhost",
            "http://localhost:19980",
            "http://zune-dev.localhost:19980",
            "http://127.0.0.1:19980/",
            "http://[::1]:19980",
            "http://ZUNE.LOCALHOST:1",
        ] {
            assert!(parse_loopback_realm(ok).is_ok(), "{ok}");
        }
        let t = parse_loopback_realm("http://zune-dev.localhost:19980/")
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(t.connect_addr(), "127.0.0.1:19980");
        assert_eq!(t.host_header, "zune-dev.localhost:19980");
    }

    #[test]
    fn rejects_everything_else() {
        for bad in [
            "https://chat.zulip.org",
            "https://example.com",
            "http://example.com",
            "http://chat.zulip.org:80",
            "http://localhost.example.com",
            "http://evil.com/.localhost",
            "http://127.0.0.1.example.com",
            "http://127.0.0.2:19980",
            "http://localhost@example.com",
            "https://localhost",
            "ftp://localhost",
            "localhost",
            "",
        ] {
            assert!(parse_loopback_realm(bad).is_err(), "{bad}");
        }
    }
}
