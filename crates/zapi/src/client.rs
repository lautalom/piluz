//! Async HTTP client for one Zulip Organization.

use std::fmt;
use std::time::Duration;

use reqwest::{Method, RequestBuilder, Response, StatusCode};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use url::Url;

use crate::error::safe_server_message;
use crate::realm_url::{is_clean_url_text, normalize_realm_url};
use crate::sso::is_loopback_host;
use crate::types::json_string;
use crate::{
    ApiError, ApiKeyResponse, ChannelTopicsResponse, Credentials, EventsResponse, FlagOp,
    FlagsForNarrowRequest, FlagsForNarrowResponse, GetMessagesQuery, GetMessagesResponse,
    RawMessageResponse, ReactionRequest, RegisterRequest, RegisterResponse, SecretString,
    SendMessageRequest, SendMessageResponse, ServerSettings, TypingRequest, UpdateMessageRequest,
    UploadResponse, check_feature_level,
};

const USER_AGENT: &str = concat!("Piluz/", env!("CARGO_PKG_VERSION"));
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// Timeout for the pre-login [`ZulipClient::fetch_server_settings`] probe.
const SERVER_SETTINGS_TIMEOUT: Duration = Duration::from_secs(30);
/// Largest API response body read into memory.
const MAX_API_RESPONSE_BYTES: usize = 32 * 1024 * 1024;
/// Largest upload or avatar body read by [`ZulipClient::fetch_authorized_bytes`].
const MAX_MEDIA_RESPONSE_BYTES: usize = 64 * 1024 * 1024;
/// Largest body read by [`ZulipClient::fetch_public_media_bytes`], which serves emoji images.
pub const MAX_PUBLIC_MEDIA_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
/// Longest error `code` or `queue_id` copied from a server error body.
const MAX_ERROR_FIELD_LEN: usize = 64;

/// HTTP client for one Organization, optionally authenticated as one Account.
///
/// Cloning is cheap and shares the connection pool.
///
/// Neither HTTP client follows redirects, so a password, API key, or Basic auth header is
/// never replayed to a `Location` on another host or path.
#[derive(Clone)]
pub struct ZulipClient {
    http: reqwest::Client,
    /// Used by [`ZulipClient::fetch_authorized_bytes`] and
    /// [`ZulipClient::fetch_public_media_bytes`].
    media_http: reqwest::Client,
    realm_url: Url,
    credentials: Option<Credentials>,
}

impl fmt::Debug for ZulipClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ZulipClient")
            .field("realm_url", &self.realm_url.as_str())
            .field("authenticated", &self.credentials.is_some())
            .finish()
    }
}

#[derive(Deserialize)]
struct ErrorBody {
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    msg: String,
    #[serde(default)]
    queue_id: Option<String>,
    #[serde(rename = "retry-after", default)]
    retry_after: Option<f64>,
}

#[derive(Deserialize)]
struct Ignored {}

impl ZulipClient {
    /// An authenticated client for the Account in `credentials`.
    ///
    /// Fails if the username contains `:`, which HTTP Basic auth cannot carry: the server
    /// would split the username there and read the rest as part of the API key.
    pub fn new(credentials: Credentials) -> Result<Self, ApiError> {
        if credentials.username.contains(':') {
            return Err(ApiError::InvalidUrl(
                "username must not contain ':'".to_owned(),
            ));
        }
        let realm_url = normalize_realm_url(credentials.realm_url.clone())?;
        Ok(Self {
            http: build_http()?,
            media_http: build_media_http()?,
            realm_url,
            credentials: Some(credentials),
        })
    }

    /// An unauthenticated client, for `server_settings` and `fetch_api_key` during login.
    pub fn anonymous(realm_url: Url) -> Result<Self, ApiError> {
        Ok(Self {
            http: build_http()?,
            media_http: build_media_http()?,
            realm_url: normalize_realm_url(realm_url)?,
            credentials: None,
        })
    }

    pub fn realm_url(&self) -> &Url {
        &self.realm_url
    }

    fn api_url(&self, path: &str) -> Result<Url, ApiError> {
        self.realm_url
            .join(&format!("api/v1/{path}"))
            .map_err(|e| ApiError::InvalidUrl(e.to_string()))
    }

    fn request(&self, method: Method, path: &str) -> Result<RequestBuilder, ApiError> {
        Ok(self.http.request(method, self.api_url(path)?))
    }

    fn authed(&self, method: Method, path: &str) -> Result<RequestBuilder, ApiError> {
        let creds = self.credentials.as_ref().ok_or(ApiError::Unauthorized)?;
        Ok(self
            .request(method, path)?
            .basic_auth(&creds.username, Some(creds.api_key.expose_secret())))
    }

    async fn send<T: DeserializeOwned>(&self, rb: RequestBuilder) -> Result<T, ApiError> {
        let resp = rb.send().await?;
        let status = resp.status();
        if status.is_redirection() {
            return Err(redirect_error(status));
        }
        let retry_header = resp
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok());
        let bytes = read_body_limited(resp, MAX_API_RESPONSE_BYTES).await?;
        if status.is_success() {
            return serde_json::from_slice(&bytes).map_err(|e| {
                // serde_json errors can quote values; report only the position and category.
                ApiError::Transport(format!(
                    "unexpected response shape ({:?} at line {} column {})",
                    e.classify(),
                    e.line(),
                    e.column()
                ))
            });
        }
        let body: Option<ErrorBody> = serde_json::from_slice(&bytes).ok();
        Err(map_error(status, body, retry_header))
    }

    /// `GET /server_settings` (unauthenticated).
    pub async fn server_settings(&self) -> Result<ServerSettings, ApiError> {
        self.send(self.request(Method::GET, "server_settings")?)
            .await
    }

    /// `GET /server_settings` for `realm_url` without credentials, before an Account exists:
    /// the probe that reports the feature level and `external_authentication_methods` for
    /// browser SSO. Uses the same realm URL checks, TLS, no-redirect policy, and body limit as
    /// every other request, with a 30 s timeout.
    ///
    /// Returns [`ApiError::UnsupportedFeatureLevel`] for servers below [`MIN_FEATURE_LEVEL`],
    /// so the caller can say which version was found before offering any login method.
    ///
    /// [`MIN_FEATURE_LEVEL`]: crate::MIN_FEATURE_LEVEL
    pub async fn fetch_server_settings(realm_url: &Url) -> Result<ServerSettings, ApiError> {
        let client = Self::anonymous(realm_url.clone())?;
        let settings: ServerSettings = client
            .send(
                client
                    .request(Method::GET, "server_settings")?
                    .timeout(SERVER_SETTINGS_TIMEOUT),
            )
            .await?;
        check_feature_level(settings.zulip_feature_level)?;
        Ok(settings)
    }

    /// `POST /fetch_api_key` with a username and password.
    pub async fn fetch_api_key(
        &self,
        username: &str,
        password: &SecretString,
    ) -> Result<ApiKeyResponse, ApiError> {
        let form = [
            ("username", username),
            ("password", password.expose_secret()),
        ];
        self.send(self.request(Method::POST, "fetch_api_key")?.form(&form))
            .await
    }

    /// `POST /register`. Rejects servers below [`MIN_FEATURE_LEVEL`].
    pub async fn register(&self, req: &RegisterRequest) -> Result<RegisterResponse, ApiError> {
        let resp: RegisterResponse = self
            .send(self.authed(Method::POST, "register")?.form(&req.to_form()))
            .await?;
        check_feature_level(resp.zulip_feature_level)?;
        Ok(resp)
    }

    /// `GET /events`, long-polling for up to `timeout` (use the register response's
    /// `event_queue_longpoll_timeout_secs` plus padding).
    pub async fn get_events(
        &self,
        queue_id: &str,
        last_event_id: i64,
        timeout: Duration,
    ) -> Result<EventsResponse, ApiError> {
        let query = [
            ("queue_id", queue_id.to_owned()),
            ("last_event_id", last_event_id.to_string()),
        ];
        self.send(
            self.authed(Method::GET, "events")?
                .query(&query)
                .timeout(timeout),
        )
        .await
    }

    /// `DELETE /events`.
    pub async fn delete_queue(&self, queue_id: &str) -> Result<(), ApiError> {
        let _: Ignored = self
            .send(
                self.authed(Method::DELETE, "events")?
                    .form(&[("queue_id", queue_id)]),
            )
            .await?;
        Ok(())
    }

    /// `GET /messages`.
    pub async fn get_messages(
        &self,
        query: &GetMessagesQuery,
    ) -> Result<GetMessagesResponse, ApiError> {
        self.send(
            self.authed(Method::GET, "messages")?
                .query(&query.to_query()),
        )
        .await
    }

    /// `GET /users/me/{stream_id}/topics`. Set `allow_empty_topic_name` only for servers at
    /// FL 334 or later; older servers reject the parameter.
    pub async fn get_channel_topics(
        &self,
        stream_id: u64,
        allow_empty_topic_name: bool,
    ) -> Result<ChannelTopicsResponse, ApiError> {
        let path = format!("users/me/{stream_id}/topics");
        let mut rb = self.authed(Method::GET, &path)?;
        if allow_empty_topic_name {
            rb = rb.query(&[("allow_empty_topic_name", "true")]);
        }
        self.send(rb).await
    }

    /// `POST /messages`.
    pub async fn send_message(
        &self,
        req: &SendMessageRequest,
    ) -> Result<SendMessageResponse, ApiError> {
        self.send(self.authed(Method::POST, "messages")?.form(&req.to_form()))
            .await
    }

    /// `GET /messages/{id}`, for the Markdown source of a message before editing it.
    pub async fn get_raw_message(&self, message_id: u64) -> Result<RawMessageResponse, ApiError> {
        let path = format!("messages/{message_id}");
        self.send(self.authed(Method::GET, &path)?).await
    }

    /// `PATCH /messages/{id}`.
    pub async fn update_message(
        &self,
        message_id: u64,
        req: &UpdateMessageRequest,
    ) -> Result<(), ApiError> {
        let path = format!("messages/{message_id}");
        let _: Ignored = self
            .send(self.authed(Method::PATCH, &path)?.form(&req.to_form()))
            .await?;
        Ok(())
    }

    /// `DELETE /messages/{id}`.
    pub async fn delete_message(&self, message_id: u64) -> Result<(), ApiError> {
        let path = format!("messages/{message_id}");
        let _: Ignored = self.send(self.authed(Method::DELETE, &path)?).await?;
        Ok(())
    }

    /// `POST /messages/{id}/reactions`.
    pub async fn add_reaction(
        &self,
        message_id: u64,
        reaction: &ReactionRequest,
    ) -> Result<(), ApiError> {
        let path = format!("messages/{message_id}/reactions");
        let _: Ignored = self
            .send(self.authed(Method::POST, &path)?.form(&reaction.to_form()))
            .await?;
        Ok(())
    }

    /// `DELETE /messages/{id}/reactions`.
    pub async fn remove_reaction(
        &self,
        message_id: u64,
        reaction: &ReactionRequest,
    ) -> Result<(), ApiError> {
        let path = format!("messages/{message_id}/reactions");
        let _: Ignored = self
            .send(
                self.authed(Method::DELETE, &path)?
                    .form(&reaction.to_form()),
            )
            .await?;
        Ok(())
    }

    /// `POST /user_uploads` as multipart.
    pub async fn upload_file(
        &self,
        filename: &str,
        bytes: Vec<u8>,
    ) -> Result<UploadResponse, ApiError> {
        let part = reqwest::multipart::Part::bytes(bytes).file_name(filename.to_owned());
        let form = reqwest::multipart::Form::new().part("file", part);
        self.send(self.authed(Method::POST, "user_uploads")?.multipart(form))
            .await
    }

    /// True if the Account's credentials may be sent with a request for `url`, which may be
    /// relative to `realm`.
    ///
    /// The target must have the realm's origin, carry no username or password, and have a path
    /// under the realm's own `user_uploads/` or `user_avatars/` (so `/chat/user_uploads/` for
    /// a realm served at `/chat/`). Paths containing `%2f`, `%5c`, `%25`, `;`, or `\` are
    /// refused, since servers and proxies may decode or split them differently and reach a
    /// path outside those prefixes.
    pub fn is_authorized_media_url(realm: &Url, url: &str) -> bool {
        let Ok(realm) = normalize_realm_url(realm.clone()) else {
            return false;
        };
        if url.contains('\\') {
            return false;
        }
        let Ok(target) = realm.join(url) else {
            return false;
        };
        if target.origin() != realm.origin()
            || !target.username().is_empty()
            || target.password().is_some()
        {
            return false;
        }
        let path = target.path();
        let lower = path.to_ascii_lowercase();
        if ["%2f", "%5c", "%25", ";", "\\"]
            .iter()
            .any(|bad| lower.contains(bad))
        {
            return false;
        }
        let base = realm.path();
        ["user_uploads/", "user_avatars/"].iter().any(|prefix| {
            path.strip_prefix(base)
                .is_some_and(|p| p.starts_with(prefix))
        })
    }

    /// Downloads `/user_uploads/...` or `/user_avatars/...` with the Account's credentials.
    ///
    /// `url` may be relative to the realm. Credentials are only sent to targets accepted by
    /// [`ZulipClient::is_authorized_media_url`]. Redirects are not followed: a 3xx answer is
    /// an error, and its `Location` (which may carry a signed token) is not reported. Bodies
    /// over 64 MiB are refused.
    pub async fn fetch_authorized_bytes(&self, url: &str) -> Result<Vec<u8>, ApiError> {
        if !Self::is_authorized_media_url(&self.realm_url, url) {
            return Err(ApiError::InvalidUrl(
                "refusing to send credentials outside the realm's uploads and avatars".to_owned(),
            ));
        }
        let target = self
            .realm_url
            .join(url)
            .map_err(|e| ApiError::InvalidUrl(e.to_string()))?;
        let creds = self.credentials.as_ref().ok_or(ApiError::Unauthorized)?;
        let resp = self
            .media_http
            .get(target)
            .basic_auth(&creds.username, Some(creds.api_key.expose_secret()))
            .send()
            .await?;
        let status = resp.status();
        if status.is_redirection() {
            return Err(redirect_error(status));
        }
        if !status.is_success() {
            return Err(map_error(status, None, None));
        }
        read_body_limited(resp, MAX_MEDIA_RESPONSE_BYTES).await
    }

    /// True if [`ZulipClient::fetch_public_media_bytes`] may request `url` for an Account of
    /// `realm`.
    ///
    /// `url` must be absolute, with no whitespace around it, and carry no username, password,
    /// `\`, or control character.
    /// `https` is accepted on any host, since custom emoji may live on a CDN. `http` is
    /// accepted only for a loopback host when the realm itself is `http` on loopback.
    pub fn is_public_media_url(realm: &Url, url: &str) -> bool {
        let Ok(realm) = normalize_realm_url(realm.clone()) else {
            return false;
        };
        if !is_clean_url_text(url) {
            return false;
        }
        let Ok(target) = Url::parse(url) else {
            return false;
        };
        if !target.username().is_empty()
            || target.password().is_some()
            || target.host_str().is_none_or(str::is_empty)
        {
            return false;
        }
        match target.scheme() {
            "https" => true,
            "http" => {
                realm.scheme() == "http" && is_loopback_host(&realm) && is_loopback_host(&target)
            }
            _ => false,
        }
    }

    /// Downloads an absolute media URL, such as a custom emoji on a CDN, without the Account's
    /// credentials: the request has no `Authorization` header.
    ///
    /// Only targets accepted by [`ZulipClient::is_public_media_url`] are requested. Redirects
    /// are not followed, and bodies over [`MAX_PUBLIC_MEDIA_RESPONSE_BYTES`] are refused.
    pub async fn fetch_public_media_bytes(&self, url: &str) -> Result<Vec<u8>, ApiError> {
        if !Self::is_public_media_url(&self.realm_url, url) {
            return Err(ApiError::InvalidUrl(
                "refusing to fetch this public media URL".to_owned(),
            ));
        }
        let target = Url::parse(url).map_err(|e| ApiError::InvalidUrl(e.to_string()))?;
        let resp = self.media_http.get(target).send().await?;
        let status = resp.status();
        if status.is_redirection() {
            return Err(redirect_error(status));
        }
        if !status.is_success() {
            return Err(map_error(status, None, None));
        }
        read_body_limited(resp, MAX_PUBLIC_MEDIA_RESPONSE_BYTES).await
    }

    /// `POST /typing`.
    pub async fn set_typing(&self, req: &TypingRequest) -> Result<(), ApiError> {
        let _: Ignored = self
            .send(self.authed(Method::POST, "typing")?.form(&req.to_form()))
            .await?;
        Ok(())
    }

    /// `POST /messages/flags`.
    pub async fn update_message_flags(
        &self,
        message_ids: &[u64],
        op: FlagOp,
        flag: &str,
    ) -> Result<(), ApiError> {
        let form = [
            ("messages", json_string(message_ids)),
            ("op", op.as_str().to_owned()),
            ("flag", flag.to_owned()),
        ];
        let _: Ignored = self
            .send(self.authed(Method::POST, "messages/flags")?.form(&form))
            .await?;
        Ok(())
    }

    /// `POST /messages/flags/narrow`.
    pub async fn update_message_flags_for_narrow(
        &self,
        req: &FlagsForNarrowRequest,
    ) -> Result<FlagsForNarrowResponse, ApiError> {
        self.send(
            self.authed(Method::POST, "messages/flags/narrow")?
                .form(&req.to_form()),
        )
        .await
    }

    /// `POST /user_topics`; `visibility_policy` is 0 none, 1 muted, 2 unmuted, 3 followed.
    pub async fn update_user_topic(
        &self,
        stream_id: u64,
        topic: &str,
        visibility_policy: u8,
    ) -> Result<(), ApiError> {
        let form = [
            ("stream_id", stream_id.to_string()),
            ("topic", topic.to_owned()),
            ("visibility_policy", visibility_policy.to_string()),
        ];
        let _: Ignored = self
            .send(self.authed(Method::POST, "user_topics")?.form(&form))
            .await?;
        Ok(())
    }

    /// `POST /submessage` for poll and todo widgets. `content` is a JSON string.
    pub async fn post_submessage(
        &self,
        message_id: u64,
        msg_type: &str,
        content: &str,
    ) -> Result<(), ApiError> {
        let form = [
            ("message_id", message_id.to_string()),
            ("msg_type", msg_type.to_owned()),
            ("content", content.to_owned()),
        ];
        let _: Ignored = self
            .send(self.authed(Method::POST, "submessage")?.form(&form))
            .await?;
        Ok(())
    }
}

fn build_http() -> Result<reqwest::Client, ApiError> {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .https_only(false)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(ApiError::from)
}

fn build_media_http() -> Result<reqwest::Client, ApiError> {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .https_only(false)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(ApiError::from)
}

/// The error for a 3xx answer. The `Location` header is left out: it may name a host the
/// server wants credentials sent to, or carry a signed token.
fn redirect_error(status: StatusCode) -> ApiError {
    ApiError::InvalidUrl(format!(
        "refusing to follow HTTP {} redirect",
        status.as_u16()
    ))
}

/// Reads a response body of at most `limit` bytes. A larger `Content-Length` is refused before
/// reading, and a body without one stops at the first chunk that crosses the limit.
async fn read_body_limited(mut resp: Response, limit: usize) -> Result<Vec<u8>, ApiError> {
    let too_large = || ApiError::Transport(format!("response body exceeds {limit} bytes"));
    if resp.content_length().is_some_and(|len| len > limit as u64) {
        return Err(too_large());
    }
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        if body.len() + chunk.len() > limit {
            return Err(too_large());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Keeps a server-supplied identifier only if it is short and made of ASCII letters, digits,
/// and the characters in `extra`, so error values cannot carry free text into logs.
fn safe_identifier(value: Option<String>, extra: &[u8]) -> Option<String> {
    value.filter(|v| {
        !v.is_empty()
            && v.len() <= MAX_ERROR_FIELD_LEN
            && v.bytes()
                .all(|b| b.is_ascii_alphanumeric() || extra.contains(&b))
    })
}

fn map_error(status: StatusCode, body: Option<ErrorBody>, retry_header: Option<u64>) -> ApiError {
    let code = safe_identifier(body.as_ref().and_then(|b| b.code.clone()), b"_-");
    if code.as_deref() == Some("BAD_EVENT_QUEUE_ID") {
        // Queue ids look like `1517975029:0`, so `:` and `.` are allowed as well.
        return ApiError::BadEventQueueId {
            queue_id: safe_identifier(body.and_then(|b| b.queue_id), b"_-:.").unwrap_or_default(),
        };
    }
    match status {
        StatusCode::UNAUTHORIZED => ApiError::Unauthorized,
        StatusCode::TOO_MANY_REQUESTS => ApiError::RateLimited {
            retry_after_secs: body
                .and_then(|b| b.retry_after)
                .map(|s| s.ceil().max(0.0) as u64)
                .or(retry_header),
        },
        _ => ApiError::Http {
            status: status.as_u16(),
            code,
            message: body
                .map(|b| safe_server_message(&b.msg))
                .unwrap_or_default(),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error;
    use std::io::{self, Read, Write};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::thread;
    use std::time::Instant;

    use super::*;

    /// Reads one HTTP request: the head and a `Content-Length` body.
    fn read_request(stream: &mut TcpStream) -> Vec<u8> {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buf[..end]).to_ascii_lowercase();
                let body_len = head
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:"))
                    .and_then(|v| v.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                if buf.len() >= end + 4 + body_len {
                    return buf;
                }
            }
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => return buf,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        }
    }

    /// Accepts one connection on `listener` within five seconds.
    fn accept_within_deadline(listener: &TcpListener) -> io::Result<TcpStream> {
        listener.set_nonblocking(true)?;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false)?;
                    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
                    return Ok(stream);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// Serves `response` to the first connection and returns the request it received.
    fn serve_once(response: Vec<u8>) -> io::Result<(SocketAddr, thread::JoinHandle<Vec<u8>>)> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let handle = thread::spawn(move || {
            let Ok(mut stream) = accept_within_deadline(&listener) else {
                return Vec::new();
            };
            let request = read_request(&mut stream);
            let _ = stream.write_all(&response);
            request
        });
        Ok((addr, handle))
    }

    #[tokio::test]
    async fn api_client_does_not_follow_redirects() -> Result<(), Box<dyn Error>> {
        let target = TcpListener::bind("127.0.0.1:0")?;
        target.set_nonblocking(true)?;
        let target_addr = target.local_addr()?;
        for status in ["307 Temporary Redirect", "308 Permanent Redirect"] {
            let response = format!(
                "HTTP/1.1 {status}\r\nLocation: http://{target_addr}/api/v1/fetch_api_key?sig=LOCATIONSECRET\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let (addr, server) = serve_once(response.into_bytes())?;
            let client = ZulipClient::anonymous(Url::parse(&format!("http://{addr}/"))?)?;
            let result = client
                .fetch_api_key("owner@zune.test", &SecretString::new("hunter2-password"))
                .await;
            let request = server.join().map_err(|_| "server thread panicked")?;
            let request = String::from_utf8_lossy(&request);
            assert!(
                request.starts_with("POST /api/v1/fetch_api_key "),
                "{request}"
            );
            let Err(err) = result else {
                panic!("{status}: redirect was treated as success");
            };
            assert!(matches!(err, ApiError::InvalidUrl(_)), "{status}: {err:?}");
            let text = format!("{err} {err:?}");
            assert!(!text.contains("LOCATIONSECRET"), "{text}");
            assert!(!text.contains(&target_addr.to_string()), "{text}");
            match target.accept() {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                other => panic!("{status}: redirect target was contacted: {other:?}"),
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn response_bodies_are_bounded() -> Result<(), Box<dyn Error>> {
        let body = vec![b'x'; 2000];
        let mut declared =
            b"HTTP/1.1 200 OK\r\nContent-Length: 2000\r\nConnection: close\r\n\r\n".to_vec();
        declared.extend_from_slice(&body);
        let mut chunked =
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n".to_vec();
        for _ in 0..2 {
            chunked.extend_from_slice(b"3e8\r\n");
            chunked.extend_from_slice(&body[..1000]);
            chunked.extend_from_slice(b"\r\n");
        }
        chunked.extend_from_slice(b"0\r\n\r\n");
        let http = reqwest::Client::new();
        for (name, response, limit, ok) in [
            ("declared length over limit", declared.clone(), 1000, false),
            ("chunked body over limit", chunked.clone(), 1000, false),
            ("declared length at limit", declared, 2000, true),
            ("chunked body at limit", chunked, 2000, true),
        ] {
            let (addr, server) = serve_once(response)?;
            let resp = http.get(format!("http://{addr}/")).send().await?;
            let result = read_body_limited(resp, limit).await;
            server.join().map_err(|_| "server thread panicked")?;
            match result {
                Ok(bytes) => assert!(ok && bytes.len() == 2000, "{name}: {} bytes", bytes.len()),
                Err(err) => assert!(
                    !ok && matches!(err, ApiError::Transport(_)),
                    "{name}: {err:?}"
                ),
            }
        }
        Ok(())
    }

    #[test]
    fn plain_http_is_only_allowed_for_loopback() -> Result<(), Box<dyn Error>> {
        for ok in [
            "http://127.0.0.1:8080",
            "http://127.5.5.5/",
            "http://[::1]:8080",
            "http://localhost:8080",
            "http://LOCALHOST/",
            "http://zune-dev.localhost:19980",
            "https://chat.example.com",
            "https://203.0.113.9/",
        ] {
            assert!(normalize_realm_url(Url::parse(ok)?).is_ok(), "{ok}");
        }
        for bad in [
            "http://chat.example.com",
            "http://localhost.example.com/",
            "http://notlocalhost/",
            "http://10.0.0.1/",
            "http://[::2]/",
        ] {
            assert!(
                matches!(
                    normalize_realm_url(Url::parse(bad)?),
                    Err(ApiError::InvalidUrl(_))
                ),
                "{bad}"
            );
        }
        Ok(())
    }

    #[test]
    fn authorized_media_urls() -> Result<(), Box<dyn Error>> {
        let realm = Url::parse("https://chat.zune.test")?;
        for ok in [
            "/user_uploads/1/a.png",
            "/user_avatars/2/x.png?s=50",
            "user_uploads/1/a%20b.png",
            "https://chat.zune.test/user_uploads/1/a.png",
        ] {
            assert!(ZulipClient::is_authorized_media_url(&realm, ok), "{ok}");
        }
        for bad in [
            "https://evil.test/user_uploads/1/a.png",
            "//evil.test/user_uploads/1/a.png",
            "http://chat.zune.test/user_uploads/1/a.png",
            "https://chat.zune.test:8443/user_uploads/1/a.png",
            "/api/v1/users/me",
            "/user_uploadsx/1/a.png",
            "/user_uploads/../api/v1/users/me",
            "/user_uploads/%2e%2e/api/v1/users/me",
            "/user_uploads/..%2fapi",
            "/user_uploads/..%2Fapi",
            "/user_uploads/..%5capi",
            "/user_uploads/%252e%252e/api",
            "/user_uploads/1/a.png;jsessionid=x",
            "/user_uploads\\..\\api",
            "https://u@chat.zune.test/user_uploads/1/a.png",
            "https://u:p@chat.zune.test/user_uploads/1/a.png",
            "https://:p@chat.zune.test/user_uploads/1/a.png",
        ] {
            assert!(!ZulipClient::is_authorized_media_url(&realm, bad), "{bad}");
        }

        let subpath = Url::parse("https://zune.test/chat")?;
        for ok in ["/chat/user_uploads/1/a.png", "user_avatars/2/x.png"] {
            assert!(ZulipClient::is_authorized_media_url(&subpath, ok), "{ok}");
        }
        for bad in [
            "/user_uploads/1/a.png",
            "/chat/api/v1/users/me",
            "/chatuser_uploads/1",
        ] {
            assert!(
                !ZulipClient::is_authorized_media_url(&subpath, bad),
                "{bad}"
            );
        }
        Ok(())
    }

    #[test]
    fn public_media_urls() -> Result<(), Box<dyn Error>> {
        let https = Url::parse("https://chat.zune.test")?;
        let loopback = Url::parse("http://127.0.0.1:9991")?;
        for ok in [
            "https://cdn.zune.test/emoji/1.png?v=2",
            "https://chat.zune.test/user_avatars/2/emoji/images/1.png",
        ] {
            assert!(ZulipClient::is_public_media_url(&https, ok), "{ok}");
            assert!(ZulipClient::is_public_media_url(&loopback, ok), "{ok}");
        }
        for ok in ["http://localhost:9000/1.png", "http://[::1]/1.png"] {
            assert!(ZulipClient::is_public_media_url(&loopback, ok), "{ok}");
            assert!(!ZulipClient::is_public_media_url(&https, ok), "{ok}");
        }
        for bad in [
            "",
            "   ",
            " https://cdn.zune.test/1.png ",
            "https://cdn.zune.test/1.png ",
            "/user_avatars/2/emoji/images/1.png",
            "//cdn.zune.test/1.png",
            "http://cdn.zune.test/1.png",
            "https://user@cdn.zune.test/1.png",
            "https://user:pass@cdn.zune.test/1.png",
            "https://:pass@cdn.zune.test/1.png",
            "https://cdn.zune.test\\1.png",
            "https://cdn.zune.test/1\n.png",
            "https://",
            "file:///etc/passwd",
            "data:image/png;base64,AAAA",
        ] {
            assert!(!ZulipClient::is_public_media_url(&https, bad), "{bad:?}");
            assert!(!ZulipClient::is_public_media_url(&loopback, bad), "{bad:?}");
        }
        let remote_http = Url::parse("http://chat.zune.test")?;
        assert!(!ZulipClient::is_public_media_url(
            &remote_http,
            "https://cdn.zune.test/1.png"
        ));
        Ok(())
    }

    #[test]
    fn usernames_with_colons_are_refused() -> Result<(), Box<dyn Error>> {
        let result = ZulipClient::new(Credentials {
            realm_url: Url::parse("https://chat.zune.test")?,
            username: "evil:extra@zune.test".to_owned(),
            api_key: SecretString::new("k"),
        });
        let Err(err) = result else {
            panic!("username with ':' accepted");
        };
        assert!(matches!(err, ApiError::InvalidUrl(_)), "{err:?}");
        assert!(!err.to_string().contains("evil"), "{err}");
        Ok(())
    }

    #[test]
    fn error_codes_and_queue_ids_are_restricted() {
        let body = |code: &str, queue_id: &str| ErrorBody {
            code: Some(code.to_owned()),
            msg: String::new(),
            queue_id: Some(queue_id.to_owned()),
            retry_after: None,
        };
        assert!(matches!(
            map_error(StatusCode::BAD_REQUEST, Some(body("BAD_EVENT_QUEUE_ID", "1517975029:0")), None),
            ApiError::BadEventQueueId { queue_id } if queue_id == "1517975029:0"
        ));
        assert!(matches!(
            map_error(StatusCode::BAD_REQUEST, Some(body("BAD_EVENT_QUEUE_ID", "q1 owner@zune.test")), None),
            ApiError::BadEventQueueId { queue_id } if queue_id.is_empty()
        ));
        for bad in [
            "BAD REQUEST",
            "x\ny",
            "owner@zune.test",
            &"A".repeat(65),
            "",
        ] {
            assert!(
                matches!(
                    map_error(StatusCode::BAD_REQUEST, Some(body(bad, "")), None),
                    ApiError::Http { code: None, .. }
                ),
                "{bad:?}"
            );
        }
        assert!(matches!(
            map_error(StatusCode::BAD_REQUEST, Some(body("STREAM_DOES-NOT_EXIST1", "")), None),
            ApiError::Http { code: Some(c), .. } if c == "STREAM_DOES-NOT_EXIST1"
        ));
    }

    #[tokio::test]
    async fn huge_error_messages_are_capped_and_scrubbed() -> Result<(), Box<dyn Error>> {
        let leaks = [
            "https://files.zune.test/a?x=1",
            "/user_uploads/temporary/T0k3n/a.png",
            "sig=s1gn",
            "signature=s1gn",
            "secret=s3cr3t",
            "owner@zune.test",
        ];
        let echo = r#"narrow: [{\"operator\":\"search\",\"operand\":\"my private plan\"}]"#;
        let body = format!(
            r#"{{"result":"error","code":"BAD_REQUEST","msg":"Refused {} {echo} {}"}}"#,
            leaks.join(" "),
            "é ".repeat(32 * 1024),
        );
        assert!(body.len() > 64 * 1024);
        let mut response = format!(
            "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        response.extend_from_slice(body.as_bytes());
        let (addr, server) = serve_once(response)?;
        let client = ZulipClient::anonymous(Url::parse(&format!("http://{addr}/"))?)?;
        let result = client.server_settings().await;
        server.join().map_err(|_| "server thread panicked")?;
        let Err(err) = result else {
            panic!("HTTP 400 was treated as success");
        };
        let ApiError::Http { code, message, .. } = &err else {
            panic!("unexpected error {err:?}");
        };
        assert_eq!(code.as_deref(), Some("BAD_REQUEST"));
        assert!(message.starts_with("Refused [REDACTED]"), "{message}");
        assert!(message.len() <= 512, "{} bytes", message.len());
        let shown = format!("{err} {err:?}");
        for leak in leaks
            .iter()
            .chain(&["zune.test", "T0k3n", "s1gn", "s3cr3t", "private"])
        {
            assert!(!shown.contains(leak), "{leak} leaked in {shown}");
        }

        // Plain words, so only the cap shortens the message.
        let body = ErrorBody {
            code: None,
            msg: "é ".repeat(32 * 1024),
            queue_id: None,
            retry_after: None,
        };
        let ApiError::Http { message, .. } = map_error(StatusCode::BAD_REQUEST, Some(body), None)
        else {
            panic!("HTTP 400 did not map to ApiError::Http");
        };
        assert!((400..=512).contains(&message.len()), "{}", message.len());
        Ok(())
    }

    #[test]
    fn realm_url_keeps_path_prefix_and_drops_query() -> Result<(), Box<dyn std::error::Error>> {
        let url = normalize_realm_url(Url::parse("https://zune.test/chat?x=1#f")?)?;
        assert_eq!(url.as_str(), "https://zune.test/chat/");
        let client = ZulipClient::anonymous(url)?;
        assert_eq!(
            client.api_url("register")?.as_str(),
            "https://zune.test/chat/api/v1/register"
        );
        assert!(normalize_realm_url(Url::parse("ftp://zune.test")?).is_err());
        assert!(normalize_realm_url(Url::parse("https://u:p@zune.test")?).is_err());
        Ok(())
    }

    #[test]
    fn maps_queue_expiry_and_rate_limits() {
        let body = ErrorBody {
            code: Some("BAD_EVENT_QUEUE_ID".to_owned()),
            msg: "Bad event queue ID: q1".to_owned(),
            queue_id: Some("q1".to_owned()),
            retry_after: None,
        };
        assert!(matches!(
            map_error(StatusCode::BAD_REQUEST, Some(body), None),
            ApiError::BadEventQueueId { queue_id } if queue_id == "q1"
        ));
        let body = ErrorBody {
            code: Some("RATE_LIMIT_HIT".to_owned()),
            msg: String::new(),
            queue_id: None,
            retry_after: Some(2.5),
        };
        assert!(matches!(
            map_error(StatusCode::TOO_MANY_REQUESTS, Some(body), None),
            ApiError::RateLimited {
                retry_after_secs: Some(3)
            }
        ));
    }

    #[tokio::test]
    async fn refuses_credentials_for_foreign_origin() -> Result<(), Box<dyn std::error::Error>> {
        let client = ZulipClient::new(Credentials {
            realm_url: Url::parse("https://chat.zune.test")?,
            username: "u".to_owned(),
            api_key: SecretString::new("k"),
        })?;
        let err = client
            .fetch_authorized_bytes("https://evil.test/user_uploads/1/a.png")
            .await;
        assert!(matches!(err, Err(ApiError::InvalidUrl(_))));
        let err = client.fetch_authorized_bytes("/api/v1/users/me").await;
        assert!(matches!(err, Err(ApiError::InvalidUrl(_))));
        Ok(())
    }
}
