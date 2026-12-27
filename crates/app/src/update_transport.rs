//! [`ReqwestUpdateTransport`]: the HTTP side of `zplatform::updater` (ADR 0007).

use std::fmt;
use std::io::{self, Read};
use std::time::{Duration, Instant};

use reqwest::header::LOCATION;
use reqwest::redirect::Policy;
use tokio::runtime::Handle;
use tokio::sync::mpsc::{Receiver, Sender, channel};
use url::Url;
use zplatform::updater::{HttpRequest, HttpResponse, Transport, TransportError};

use crate::{has_unsafe_url_byte, is_loopback_host, is_strict_url_text};

const USER_AGENT: &str = concat!("Piluz/", env!("CARGO_PKG_VERSION"));
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Longest silence between two reads of a response. The whole download has no limit unless
/// the request sets one.
const READ_TIMEOUT: Duration = Duration::from_secs(60);
/// Body chunks held between the network task and the reader.
const CHANNEL_CHUNKS: usize = 4;
/// Redirects followed for one request.
const MAX_REDIRECTS: usize = 5;
const TIMED_OUT: &str = "the update server took too long to answer";

/// Hosts that serve GitHub release files: `github.com` answers with a redirect to one of the
/// other two, and `releases/latest/download/` first redirects within `github.com`.
const GITHUB_RELEASE_HOSTS: [&str; 3] = [
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

/// A body chunk, or why the body ended early. An empty chunk marks the end of the body, so a
/// network task that vanishes is not taken for a complete download.
type Chunk = Result<Vec<u8>, String>;

/// [`Transport`] over `reqwest` with rustls: `https://` only, with bodies streamed through a
/// bounded channel. Redirects are refused, except to hosts named with
/// [`Self::with_redirect_hosts`].
///
/// Requests run on the Tokio runtime behind `runtime`. [`Transport::get`] and the returned
/// body block, so call them from a blocking or background thread, never from the UI thread or
/// an async task.
///
/// Errors name a failure and never the request URL or a redirect target.
#[derive(Clone)]
pub struct ReqwestUpdateTransport {
    client: reqwest::Client,
    runtime: Handle,
    allow_loopback_http: bool,
    /// Lowercase. Empty means every redirect is refused.
    allowed_redirect_hosts: Vec<String>,
}

impl fmt::Debug for ReqwestUpdateTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReqwestUpdateTransport")
            .field("allow_loopback_http", &self.allow_loopback_http)
            .field("allowed_redirect_hosts", &self.allowed_redirect_hosts)
            .finish_non_exhaustive()
    }
}

impl ReqwestUpdateTransport {
    /// `allow_loopback_http` accepts plain `http://` to this machine for local test servers.
    /// Release builds ignore it. Every redirect is refused until
    /// [`Self::with_redirect_hosts`] names hosts.
    pub fn new(runtime: Handle, allow_loopback_http: bool) -> Result<Self, TransportError> {
        let client = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .redirect(Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(READ_TIMEOUT)
            .pool_max_idle_per_host(2)
            .pool_idle_timeout(Duration::from_secs(30))
            .build()
            .map_err(|_| TransportError::Tls("could not set up the update client".to_owned()))?;
        Ok(Self {
            client,
            runtime,
            allow_loopback_http: allow_loopback_http && cfg!(debug_assertions),
            allowed_redirect_hosts: Vec::new(),
        })
    }

    /// Follows up to five redirects per request when each one goes to one of
    /// `hosts`, on any port. The names must match in full, so a subdomain needs its own entry,
    /// and so does the host of the request URL. Replaces the hosts of an earlier call.
    pub fn with_redirect_hosts<I, S>(mut self, hosts: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.allowed_redirect_hosts = hosts
            .into_iter()
            .map(|host| host.into().to_ascii_lowercase())
            .filter(|host| !host.is_empty())
            .collect();
        self
    }
}

/// The hosts to pass to [`ReqwestUpdateTransport::with_redirect_hosts`] for `manifest_url`:
/// those of GitHub Releases when it is an `https://github.com` URL, else none.
pub fn github_release_redirect_hosts(manifest_url: &str) -> Vec<String> {
    let on_github = Url::parse(manifest_url)
        .is_ok_and(|url| url.scheme() == "https" && url.host_str() == Some("github.com"));
    if on_github {
        GITHUB_RELEASE_HOSTS.map(str::to_owned).to_vec()
    } else {
        Vec::new()
    }
}

impl Transport for ReqwestUpdateTransport {
    fn get(&self, req: &HttpRequest) -> Result<HttpResponse, TransportError> {
        let initial = check_url(&req.url, self.allow_loopback_http)?;
        let started = Instant::now();
        let mut current = initial.clone();
        let mut redirects = 0;
        let response = loop {
            let mut request = self.client.get(current.clone());
            // The headers were meant for the server the caller named.
            if current.origin() == initial.origin() {
                for (name, value) in &req.headers {
                    request = request.header(name, value);
                }
            }
            // One deadline for all hops and the body, which `reqwest` counts too.
            if let Some(timeout) = req.timeout {
                let remaining = timeout.saturating_sub(started.elapsed());
                if remaining.is_zero() {
                    return Err(TransportError::Network(TIMED_OUT.to_owned()));
                }
                request = request.timeout(remaining);
            }
            // `send` starts its timeout timer when called, which needs the runtime's context.
            let response = self
                .runtime
                .block_on(async { request.send().await })
                .map_err(send_error)?;
            let status = response.status().as_u16();
            if !(300..=399).contains(&status) {
                break response;
            }
            if self.allowed_redirect_hosts.is_empty()
                || !matches!(status, 301 | 302 | 303 | 307 | 308)
            {
                return Err(redirect_refused(&format!("HTTP {status}")));
            }
            if redirects == MAX_REDIRECTS {
                return Err(redirect_refused("too many in a row"));
            }
            redirects += 1;
            let location = response
                .headers()
                .get(LOCATION)
                .and_then(|value| value.to_str().ok())
                .ok_or_else(|| redirect_refused("it names no usable address"))?;
            current = check_redirect(
                &initial,
                &current,
                location,
                &self.allowed_redirect_hosts,
                self.allow_loopback_http,
            )?;
        };
        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .filter_map(|(name, value)| Some((name.to_string(), value.to_str().ok()?.to_owned())))
            .collect();
        let (chunks, received) = channel(CHANNEL_CHUNKS);
        self.runtime.spawn(forward_body(response, chunks));
        Ok(HttpResponse {
            status,
            headers,
            body: Box::new(BodyReader {
                chunks: received,
                current: Vec::new(),
                position: 0,
                finished: false,
            }),
        })
    }
}

/// `https://` with a host and no credentials, or loopback `http://` when allowed.
fn check_url(raw: &str, allow_loopback_http: bool) -> Result<Url, TransportError> {
    let refuse = |why: &str| TransportError::Policy(format!("update URL refused: {why}"));
    if !is_strict_url_text(raw) {
        return Err(refuse("not a plain URL without credentials"));
    }
    let url = Url::parse(raw).map_err(|_| refuse("not a valid URL"))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(refuse("it contains credentials"));
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err(refuse("it has no host"));
    }
    match url.scheme() {
        "https" => Ok(url),
        "http" if allow_loopback_http && is_loopback_host(&url) => Ok(url),
        _ => Err(refuse("it must use https")),
    }
}

/// `why` must not quote the target, which can hold a signed query.
fn redirect_refused(why: &str) -> TransportError {
    TransportError::RedirectRefused(format!(
        "the update server answered with a redirect ({why})"
    ))
}

/// Resolves the `Location` of a redirect from `current` and returns it when it may be
/// followed. `initial` is the URL the caller asked for.
fn check_redirect(
    initial: &Url,
    current: &Url,
    location: &str,
    allowed_hosts: &[String],
    allow_loopback_http: bool,
) -> Result<Url, TransportError> {
    // `join` would repair these, so `check_url` could not see them.
    if has_unsafe_url_byte(location) {
        return Err(redirect_refused("its address is malformed"));
    }
    let next = current
        .join(location)
        .map_err(|_| redirect_refused("its address is malformed"))?;
    let next = check_url(next.as_str(), allow_loopback_http)?;
    if current.scheme() == "https" && next.scheme() != "https" {
        return Err(redirect_refused("it leaves https"));
    }
    if is_loopback_host(&next) && !is_loopback_host(initial) {
        return Err(redirect_refused("it leads to this computer"));
    }
    let listed = next
        .host_str()
        .is_some_and(|host| allowed_hosts.iter().any(|h| h.eq_ignore_ascii_case(host)));
    if !listed {
        return Err(redirect_refused("its host is not allowed"));
    }
    Ok(next)
}

/// `reqwest` errors quote the URL, so only the kind of failure is reported.
fn failure(err: &reqwest::Error) -> &'static str {
    if err.is_timeout() {
        TIMED_OUT
    } else if err.is_connect() {
        "could not connect to the update server"
    } else if err.is_builder() {
        "the update request was invalid"
    } else {
        "the connection to the update server failed"
    }
}

fn send_error(err: reqwest::Error) -> TransportError {
    TransportError::Network(failure(&err).to_owned())
}

/// Sends the body to the reader, waiting while the channel is full, until the body ends or the
/// reader is gone.
async fn forward_body(mut response: reqwest::Response, chunks: Sender<Chunk>) {
    loop {
        let (chunk, last) = match response.chunk().await {
            Ok(Some(bytes)) if bytes.is_empty() => continue,
            Ok(Some(bytes)) => (Ok(bytes.to_vec()), false),
            Ok(None) => (Ok(Vec::new()), true),
            Err(err) => (Err(failure(&err).to_owned()), true),
        };
        if chunks.send(chunk).await.is_err() || last {
            return;
        }
    }
}

struct BodyReader {
    chunks: Receiver<Chunk>,
    current: Vec<u8>,
    position: usize,
    finished: bool,
}

impl Read for BodyReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        while self.position == self.current.len() {
            if self.finished {
                return Ok(0);
            }
            match self.chunks.blocking_recv() {
                Some(Ok(chunk)) => {
                    self.finished = chunk.is_empty();
                    self.current = chunk;
                    self.position = 0;
                }
                Some(Err(reason)) => return Err(io::Error::other(reason)),
                None => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "the update download was interrupted",
                    ));
                }
            }
        }
        let rest = &self.current[self.position..];
        let count = rest.len().min(buf.len());
        buf[..count].copy_from_slice(&rest[..count]);
        self.position += count;
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_or_allowed_loopback_http_is_fetched() {
        for ok in [
            "https://updates.piluz.test/latest.json",
            "https://127.0.0.1:8443/latest.json",
        ] {
            assert!(check_url(ok, false).is_ok(), "{ok}");
        }
        let loopback = "http://127.0.0.1:9000/latest.json";
        assert!(check_url(loopback, true).is_ok());
        for (bad, allow) in [
            (loopback, false),
            ("http://updates.piluz.test/latest.json", true),
            ("http://localhost.evil.test/latest.json", true),
            ("https://user:sekret@updates.piluz.test/?tok=sekret", true),
            ("https://sekret@updates.piluz.test/#sekret", true),
            ("http://u:sekret@127.0.0.1/", true),
            ("file:///sekret", true),
            ("ftp://updates.piluz.test/sekret", true),
            ("sekret", true),
        ] {
            let Err(err) = check_url(bad, allow) else {
                panic!("{bad} accepted");
            };
            assert!(matches!(err, TransportError::Policy(_)), "{bad}: {err:?}");
            let text = format!("{err} {err:?}");
            assert!(
                !text.contains("sekret") && !text.contains("piluz.test"),
                "{text}"
            );
        }
        for bad in crate::MALFORMED_URLS {
            assert!(
                matches!(check_url(bad, true), Err(TransportError::Policy(_))),
                "{bad:?}"
            );
        }
    }

    /// [`check_redirect`] with `Url`s parsed from text and both test hosts allowed.
    fn redirect(
        initial: &str,
        current: &str,
        location: &str,
        allow_loopback_http: bool,
    ) -> Result<String, TransportError> {
        let parse = |raw: &str| Url::parse(raw).map_err(|e| TransportError::Io(e.to_string()));
        let allowed = [
            "updates.piluz.test",
            "assets.piluz.test",
            "127.0.0.1",
            "[::1]",
            "localhost",
        ]
        .map(str::to_owned);
        check_redirect(
            &parse(initial)?,
            &parse(current)?,
            location,
            &allowed,
            allow_loopback_http,
        )
        .map(String::from)
    }

    #[test]
    fn redirects_resolve_against_the_current_url() -> Result<(), TransportError> {
        let first = "https://updates.piluz.test/a/latest.json";
        let second = "https://assets.piluz.test/b/latest.json";
        for (current, location, expected) in [
            (
                first,
                "/v1.json?x=1",
                "https://updates.piluz.test/v1.json?x=1",
            ),
            (first, "v1.json", "https://updates.piluz.test/a/v1.json"),
            (second, "v1.json", "https://assets.piluz.test/b/v1.json"),
            (first, second, second),
            (
                first,
                "//assets.piluz.test:8443/c",
                "https://assets.piluz.test:8443/c",
            ),
            (
                first,
                "https://ASSETS.piluz.test/c",
                "https://assets.piluz.test/c",
            ),
        ] {
            assert_eq!(redirect(first, current, location, false)?, expected);
        }
        // Plain http to this machine may move to https, or to another local port.
        let local = "http://127.0.0.1:9000/latest.json";
        for next in ["http://127.0.0.1:9001/b", "https://updates.piluz.test/b"] {
            assert_eq!(redirect(local, local, next, true)?, next);
        }
        Ok(())
    }

    #[test]
    fn unsafe_redirects_are_refused_without_naming_the_target() {
        let remote = "https://updates.piluz.test/latest.json";
        let local = "https://127.0.0.1:8443/latest.json";
        let plain = "http://127.0.0.1:9000/latest.json";
        for (initial, current, location, why) in [
            // Both ends are this machine and plain http is allowed, so only the downgrade is
            // wrong.
            (local, local, "http://127.0.0.1:9000/sekret", "leaves https"),
            (plain, local, "http://127.0.0.1:9000/sekret", "leaves https"),
            (remote, remote, "https://127.0.0.1/sekret", "this computer"),
            (remote, remote, "https://[::1]/sekret", "this computer"),
            (remote, remote, "https://localhost/sekret", "this computer"),
            (remote, local, "https://127.0.0.1/sekret", "this computer"),
            (remote, remote, "https://evil.test/sekret", "not allowed"),
            (remote, remote, "//evil.test/sekret", "not allowed"),
            (
                remote,
                remote,
                "https://sekret.updates.piluz.test/",
                "not allowed",
            ),
            (
                remote,
                remote,
                "https://updates.piluz.test.evil.test/sekret",
                "not allowed",
            ),
            (
                remote,
                remote,
                "https://u:sekret@assets.piluz.test/",
                "credentials",
            ),
            (
                remote,
                remote,
                "http://assets.piluz.test/sekret",
                "must use https",
            ),
            (remote, remote, "file:///sekret", "not a plain URL"),
            (remote, remote, "https://:sekret/", "malformed"),
            (remote, remote, "/sekret\tx", "malformed"),
            (remote, remote, "/sekret x", "malformed"),
            (remote, remote, "\\\\assets.piluz.test\\sekret", "malformed"),
        ] {
            let err = match redirect(initial, current, location, true) {
                Err(err) => err,
                Ok(next) => panic!("{location} followed to {next}"),
            };
            assert!(
                matches!(
                    err,
                    TransportError::RedirectRefused(_) | TransportError::Policy(_)
                ),
                "{location}: {err:?}"
            );
            let text = format!("{err} {err:?}");
            assert!(text.contains(why), "{location}: {text}");
            for secret in ["sekret", "evil.test", "piluz.test", "127.0.0.1"] {
                assert!(!text.contains(secret), "{location}: {text}");
            }
        }
    }

    #[test]
    fn redirect_hosts_are_off_by_default_and_normalized() -> Result<(), Box<dyn std::error::Error>>
    {
        let runtime = tokio::runtime::Runtime::new()?;
        let transport = ReqwestUpdateTransport::new(runtime.handle().clone(), true)?;
        assert!(transport.allowed_redirect_hosts.is_empty());
        let transport = transport.with_redirect_hosts(["GitHub.COM", "", "a.test"]);
        assert_eq!(transport.allowed_redirect_hosts, ["github.com", "a.test"]);
        let transport = transport.with_redirect_hosts([""]);
        assert!(transport.allowed_redirect_hosts.is_empty());
        Ok(())
    }

    #[test]
    fn only_an_https_github_manifest_gets_the_github_release_hosts() {
        let path = "lautalom/piluz/releases/latest/download/latest.json";
        for url in [
            format!("https://github.com/{path}"),
            format!("https://GitHub.com/{path}"),
        ] {
            assert_eq!(
                github_release_redirect_hosts(&url),
                [
                    "github.com",
                    "objects.githubusercontent.com",
                    "release-assets.githubusercontent.com",
                ],
                "{url}"
            );
        }
        for url in [
            format!("http://github.com/{path}"),
            format!("https://evil-github.com/{path}"),
            format!("https://github.com.evil.test/{path}"),
            format!("https://sub.github.com/{path}"),
            format!("https://github.com@evil.test/{path}"),
            format!("https://evil.test/github.com/{path}"),
            format!("github.com/{path}"),
            String::new(),
        ] {
            assert!(github_release_redirect_hosts(&url).is_empty(), "{url}");
        }
    }

    #[test]
    fn a_vanished_sender_is_not_the_end_of_the_body() {
        let (chunks, received) = channel::<Chunk>(CHANNEL_CHUNKS);
        let mut reader = BodyReader {
            chunks: received,
            current: Vec::new(),
            position: 0,
            finished: false,
        };
        assert!(chunks.try_send(Ok(b"partial".to_vec())).is_ok());
        drop(chunks);
        let mut body = Vec::new();
        let err = reader.read_to_end(&mut body).err();
        assert_eq!(body, b"partial");
        assert!(err.is_some_and(|e| e.kind() == io::ErrorKind::UnexpectedEof));
    }
}
