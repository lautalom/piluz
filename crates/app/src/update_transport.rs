//! [`ReqwestUpdateTransport`]: the HTTP side of `zplatform::updater` (ADR 0007).

use std::fmt;
use std::io::{self, Read};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::time::Duration;

use reqwest::redirect::Policy;
use tokio::runtime::Handle;
use url::Url;
use zplatform::updater::{HttpRequest, HttpResponse, Transport, TransportError};

use crate::is_loopback_host;

const USER_AGENT: &str = concat!("Piluz/", env!("CARGO_PKG_VERSION"));
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Longest silence between two reads of a response. The whole download has no limit unless
/// the request sets one.
const READ_TIMEOUT: Duration = Duration::from_secs(60);
/// Body chunks held between the network task and the reader.
const CHANNEL_CHUNKS: usize = 4;
/// How long the network task sleeps when the reader is behind.
const FULL_CHANNEL_PAUSE: Duration = Duration::from_millis(5);

/// A body chunk, or why the body ended early. An empty chunk marks the end of the body, so a
/// network task that vanishes is not taken for a complete download.
type Chunk = Result<Vec<u8>, String>;

/// [`Transport`] over `reqwest` with rustls: `https://` only, no redirects, and bodies
/// streamed through a bounded channel.
///
/// Requests run on the Tokio runtime behind `runtime`. [`Transport::get`] and the returned
/// body block, so call them from a blocking or background thread, never from the UI thread or
/// an async task.
///
/// Errors name a failure and never the request URL.
#[derive(Clone)]
pub struct ReqwestUpdateTransport {
    client: reqwest::Client,
    runtime: Handle,
    allow_loopback_http: bool,
}

impl fmt::Debug for ReqwestUpdateTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReqwestUpdateTransport")
            .field("allow_loopback_http", &self.allow_loopback_http)
            .finish_non_exhaustive()
    }
}

impl ReqwestUpdateTransport {
    /// `allow_loopback_http` accepts plain `http://` to this machine for local test servers.
    /// Release builds ignore it.
    pub fn new(runtime: Handle, allow_loopback_http: bool) -> Result<Self, TransportError> {
        let client = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .redirect(Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(READ_TIMEOUT)
            .build()
            .map_err(|_| TransportError::Tls("could not set up the update client".to_owned()))?;
        Ok(Self {
            client,
            runtime,
            allow_loopback_http: allow_loopback_http && cfg!(debug_assertions),
        })
    }
}

impl Transport for ReqwestUpdateTransport {
    fn get(&self, req: &HttpRequest) -> Result<HttpResponse, TransportError> {
        let url = check_url(&req.url, self.allow_loopback_http)?;
        let mut request = self.client.get(url);
        for (name, value) in &req.headers {
            request = request.header(name, value);
        }
        if let Some(timeout) = req.timeout {
            request = request.timeout(timeout);
        }
        // `send` starts its timeout timer when called, which needs the runtime's context.
        let response = self
            .runtime
            .block_on(async { request.send().await })
            .map_err(send_error)?;
        let status = response.status().as_u16();
        if (300..=399).contains(&status) {
            return Err(TransportError::RedirectRefused(format!(
                "the update server answered with a redirect (HTTP {status})"
            )));
        }
        let headers = response
            .headers()
            .iter()
            .filter_map(|(name, value)| Some((name.to_string(), value.to_str().ok()?.to_owned())))
            .collect();
        let (chunks, received) = sync_channel(CHANNEL_CHUNKS);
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

/// `reqwest` errors quote the URL, so only the kind of failure is reported.
fn failure(err: &reqwest::Error) -> &'static str {
    if err.is_timeout() {
        "the update server took too long to answer"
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

/// Sends `chunk` without blocking the runtime's worker thread. Returns false when the reader
/// is gone.
async fn send_chunk(chunks: &SyncSender<Chunk>, mut chunk: Chunk) -> bool {
    loop {
        match chunks.try_send(chunk) {
            Ok(()) => return true,
            Err(TrySendError::Disconnected(_)) => return false,
            Err(TrySendError::Full(back)) => {
                chunk = back;
                tokio::time::sleep(FULL_CHANNEL_PAUSE).await;
            }
        }
    }
}

async fn forward_body(mut response: reqwest::Response, chunks: SyncSender<Chunk>) {
    loop {
        let (chunk, last) = match response.chunk().await {
            Ok(Some(bytes)) if bytes.is_empty() => continue,
            Ok(Some(bytes)) => (Ok(bytes.to_vec()), false),
            Ok(None) => (Ok(Vec::new()), true),
            Err(err) => (Err(failure(&err).to_owned()), true),
        };
        if !send_chunk(&chunks, chunk).await || last {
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
            match self.chunks.recv() {
                Ok(Ok(chunk)) => {
                    self.finished = chunk.is_empty();
                    self.current = chunk;
                    self.position = 0;
                }
                Ok(Err(reason)) => return Err(io::Error::other(reason)),
                Err(_) => {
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
    }

    #[test]
    fn a_vanished_sender_is_not_the_end_of_the_body() {
        let (chunks, received) = sync_channel::<Chunk>(CHANNEL_CHUNKS);
        let mut reader = BodyReader {
            chunks: received,
            current: Vec::new(),
            position: 0,
            finished: false,
        };
        assert!(chunks.send(Ok(b"partial".to_vec())).is_ok());
        drop(chunks);
        let mut body = Vec::new();
        let err = reader.read_to_end(&mut body).err();
        assert_eq!(body, b"partial");
        assert!(err.is_some_and(|e| e.kind() == io::ErrorKind::UnexpectedEof));
    }
}
