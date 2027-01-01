//! Async HTTP client for one Zulip Organization.

use std::fmt;
use std::sync::OnceLock;
use std::time::Duration;

use reqwest::{Method, RequestBuilder, Response, StatusCode};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::json;
use url::Url;

use crate::error::safe_server_message;
use crate::realm_url::{is_clean_url_text, normalize_realm_url};
use crate::sso::is_loopback_host;
use crate::types::json_string;
use crate::{
    ApiError, ApiKeyResponse, AvatarResponse, ChannelTopicsResponse, Credentials, EventsResponse,
    FlagOp, FlagsForNarrowRequest, FlagsForNarrowResponse, GetMessagesQuery, GetMessagesResponse,
    IDEMPOTENCY_KEY_HEADER, RawMessageResponse, ReactionRequest, RegisterRequest, RegisterResponse,
    SecretString, SendMessageRequest, SendMessageResponse, ServerSettings, SingleMessageResponse,
    TypingRequest, UpdateMessageRequest, UpdatePresenceRequest, UpdatePresenceResponse,
    UploadResponse, UserStatusDto, check_feature_level,
};

const USER_AGENT: &str = concat!("Piluz/", env!("CARGO_PKG_VERSION"));
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Whole-request timeout for API calls other than long-polls and uploads.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// Longest wait for the next bytes of a media download, including its response head.
const MEDIA_READ_TIMEOUT: Duration = Duration::from_secs(60);
/// Whole-request timeout for a media download. [`MAX_MEDIA_RESPONSE_BYTES`] at 1 Mbit/s takes
/// about 540 s.
const MEDIA_TRANSFER_TIMEOUT: Duration = Duration::from_secs(600);
/// Slowest upload rate, in bytes per second, that [`upload_timeout`] leaves time for.
const MIN_UPLOAD_RATE: u64 = 48 * 1024;
/// Timeout for the pre-login [`ZulipClient::fetch_server_settings`] probe.
const SERVER_SETTINGS_TIMEOUT: Duration = Duration::from_secs(30);
/// Largest API response body read into memory.
const MAX_API_RESPONSE_BYTES: usize = 32 * 1024 * 1024;
/// Largest upload or avatar body read by [`ZulipClient::fetch_authorized_bytes`].
const MAX_MEDIA_RESPONSE_BYTES: usize = 64 * 1024 * 1024;
/// Largest body read by [`ZulipClient::fetch_public_media_bytes`], which serves emoji images.
pub const MAX_PUBLIC_MEDIA_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
/// Largest error body read for a failed media download.
const MAX_MEDIA_ERROR_BYTES: usize = 64 * 1024;
/// Longest error `code` or `queue_id` copied from a server error body.
const MAX_ERROR_FIELD_LEN: usize = 64;

/// HTTP client for one Organization, optionally authenticated as one Account.
///
/// Cloning is cheap and shares the connection pool.
///
/// Neither HTTP client follows redirects, so a password, API key, or Basic auth header is
/// never replayed to a `Location` on another host or path.
///
/// When the Organization is on a loopback host, neither HTTP client uses a proxy, so
/// `http_proxy` cannot receive the credentials that such a realm gets over plain HTTP.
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
    /// `"error"` in every Zulip error body.
    #[serde(default)]
    result: Option<String>,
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

const POOL_MAX_IDLE_PER_HOST: usize = 4;
const POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_BODY_PREALLOC_BYTES: usize = 4 * 1024 * 1024;

static SHARED_HTTP: OnceLock<reqwest::Client> = OnceLock::new();
static SHARED_MEDIA_HTTP: OnceLock<reqwest::Client> = OnceLock::new();
static LOOPBACK_HTTP: OnceLock<reqwest::Client> = OnceLock::new();
static LOOPBACK_MEDIA_HTTP: OnceLock<reqwest::Client> = OnceLock::new();

fn cached_http(
    realm: &Url,
    loopback_slot: &OnceLock<reqwest::Client>,
    shared_slot: &OnceLock<reqwest::Client>,
    build: impl FnOnce(bool) -> Result<reqwest::Client, ApiError>,
) -> Result<reqwest::Client, ApiError> {
    let loopback = is_loopback_host(realm);
    let slot = if loopback { loopback_slot } else { shared_slot };
    if let Some(client) = slot.get() {
        return Ok(client.clone());
    }
    let built = build(loopback)?;
    Ok(slot.get_or_init(|| built).clone())
}

fn shared_http(realm: &Url) -> Result<reqwest::Client, ApiError> {
    cached_http(realm, &LOOPBACK_HTTP, &SHARED_HTTP, build_http)
}

fn shared_media_http(realm: &Url) -> Result<reqwest::Client, ApiError> {
    cached_http(
        realm,
        &LOOPBACK_MEDIA_HTTP,
        &SHARED_MEDIA_HTTP,
        |loopback| build_media_http(loopback, MEDIA_READ_TIMEOUT, MEDIA_TRANSFER_TIMEOUT),
    )
}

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
            http: shared_http(&realm_url)?,
            media_http: shared_media_http(&realm_url)?,
            realm_url,
            credentials: Some(credentials),
        })
    }

    /// An unauthenticated client, for `server_settings` and `fetch_api_key` during login.
    pub fn anonymous(realm_url: Url) -> Result<Self, ApiError> {
        let realm_url = normalize_realm_url(realm_url)?;
        Ok(Self {
            http: shared_http(&realm_url)?,
            media_http: shared_media_http(&realm_url)?,
            realm_url,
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
        let retry_header = retry_after_header(&resp);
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
    /// `event_queue_longpoll_timeout_secs` plus padding). See
    /// [`ZulipClient::get_events_now`] for a request that does not wait.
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

    /// `GET /events` with `dont_block=true`: the server answers at once, with an empty list when
    /// no event is waiting. Used to learn whether a queue still works without waiting for the
    /// next event or heartbeat.
    pub async fn get_events_now(
        &self,
        queue_id: &str,
        last_event_id: i64,
    ) -> Result<EventsResponse, ApiError> {
        let query = [
            ("queue_id", queue_id.to_owned()),
            ("last_event_id", last_event_id.to_string()),
            ("dont_block", "true".to_owned()),
        ];
        self.send(self.authed(Method::GET, "events")?.query(&query))
            .await
    }

    async fn send_ok(&self, rb: RequestBuilder) -> Result<(), ApiError> {
        let _: Ignored = self.send(rb).await?;
        Ok(())
    }

    async fn set_reaction(
        &self,
        method: Method,
        message_id: u64,
        reaction: &ReactionRequest,
    ) -> Result<(), ApiError> {
        let path = format!("messages/{message_id}/reactions");
        self.send_ok(self.authed(method, &path)?.form(&reaction.to_form()))
            .await
    }

    /// `DELETE /events`.
    pub async fn delete_queue(&self, queue_id: &str) -> Result<(), ApiError> {
        self.send_ok(
            self.authed(Method::DELETE, "events")?
                .form(&[("queue_id", queue_id)]),
        )
        .await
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

    /// `POST /messages`. [`ApiError::Connect`] says that the server never saw the message; after
    /// [`ApiError::Transport`] or an HTTP 5xx it may have been sent.
    pub async fn send_message(
        &self,
        req: &SendMessageRequest,
    ) -> Result<SendMessageResponse, ApiError> {
        let mut rb = self.authed(Method::POST, "messages")?;
        if let Some(key) = &req.idempotency_key {
            rb = rb.header(IDEMPOTENCY_KEY_HEADER, key);
        }
        self.send(rb.form(&req.to_form())).await
    }

    /// `GET /messages/{id}`, for the Markdown source of a message before editing it.
    pub async fn get_raw_message(&self, message_id: u64) -> Result<RawMessageResponse, ApiError> {
        let path = format!("messages/{message_id}");
        self.send(self.authed(Method::GET, &path)?).await
    }

    /// `GET /messages/{id}`, for where a message is now.
    pub async fn get_message(
        &self,
        message_id: u64,
        allow_empty_topic_name: bool,
    ) -> Result<SingleMessageResponse, ApiError> {
        let path = format!("messages/{message_id}");
        let mut request = self.authed(Method::GET, &path)?;
        if allow_empty_topic_name {
            request = request.query(&[("allow_empty_topic_name", "true")]);
        }
        self.send(request).await
    }

    /// `PATCH /messages/{id}`.
    pub async fn update_message(
        &self,
        message_id: u64,
        req: &UpdateMessageRequest,
    ) -> Result<(), ApiError> {
        let path = format!("messages/{message_id}");
        self.send_ok(self.authed(Method::PATCH, &path)?.form(&req.to_form()))
            .await
    }

    /// `DELETE /messages/{id}`.
    pub async fn delete_message(&self, message_id: u64) -> Result<(), ApiError> {
        let path = format!("messages/{message_id}");
        self.send_ok(self.authed(Method::DELETE, &path)?).await
    }

    /// `POST /messages/{id}/reactions`.
    pub async fn add_reaction(
        &self,
        message_id: u64,
        reaction: &ReactionRequest,
    ) -> Result<(), ApiError> {
        self.set_reaction(Method::POST, message_id, reaction).await
    }

    /// `DELETE /messages/{id}/reactions`.
    pub async fn remove_reaction(
        &self,
        message_id: u64,
        reaction: &ReactionRequest,
    ) -> Result<(), ApiError> {
        self.set_reaction(Method::DELETE, message_id, reaction)
            .await
    }

    /// `POST /user_uploads` as multipart. The timeout grows with the size of `bytes`, so large
    /// files get through on slow connections.
    pub async fn upload_file(
        &self,
        filename: &str,
        bytes: Vec<u8>,
    ) -> Result<UploadResponse, ApiError> {
        self.send(self.upload_request("user_uploads", filename, bytes)?)
            .await
    }

    /// `POST /users/me/avatar` as multipart: makes `bytes` the user's profile picture. The timeout
    /// grows with their size, as in [`ZulipClient::upload_file`]. Zulip tells the image format from
    /// the extension of `filename`.
    pub async fn upload_avatar(
        &self,
        filename: &str,
        bytes: Vec<u8>,
    ) -> Result<AvatarResponse, ApiError> {
        self.send(self.upload_request("users/me/avatar", filename, bytes)?)
            .await
    }

    /// `DELETE /users/me/avatar`: goes back to the generated profile picture.
    pub async fn delete_avatar(&self) -> Result<AvatarResponse, ApiError> {
        self.send(self.authed(Method::DELETE, "users/me/avatar")?)
            .await
    }

    /// A multipart `POST` with `bytes` as its only part, `file`.
    fn upload_request(
        &self,
        path: &str,
        filename: &str,
        bytes: Vec<u8>,
    ) -> Result<RequestBuilder, ApiError> {
        let timeout = upload_timeout(bytes.len());
        let part = reqwest::multipart::Part::bytes(bytes).file_name(filename.to_owned());
        let form = reqwest::multipart::Form::new().part("file", part);
        Ok(self
            .authed(Method::POST, path)?
            .multipart(form)
            .timeout(timeout))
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
        if !is_clean_url_text(url) {
            return false;
        }
        let Ok(target) = realm.join(url) else {
            return false;
        };
        if target.origin() != realm.origin() || crate::realm_url::has_userinfo(&target) {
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
    /// over 64 MiB are refused. A download may take ten minutes in total, but fails after 60 s
    /// without new bytes.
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
        if !resp.status().is_success() {
            return Err(media_error(resp).await);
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
        if crate::realm_url::has_userinfo(&target) || target.host_str().is_none_or(str::is_empty) {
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
        if !resp.status().is_success() {
            return Err(media_error(resp).await);
        }
        read_body_limited(resp, MAX_PUBLIC_MEDIA_RESPONSE_BYTES).await
    }

    /// `POST /typing`.
    pub async fn set_typing(&self, req: &TypingRequest) -> Result<(), ApiError> {
        self.send_ok(self.authed(Method::POST, "typing")?.form(&req.to_form()))
            .await
    }

    /// `POST /users/me/presence`. Only for human users: the server answers bots with an error.
    pub async fn update_presence(
        &self,
        req: &UpdatePresenceRequest,
    ) -> Result<UpdatePresenceResponse, ApiError> {
        self.send(
            self.authed(Method::POST, "users/me/presence")?
                .form(&req.to_form()),
        )
        .await
    }

    /// `PATCH /settings` for `presence_enabled`. `false` is Zulip's invisible mode: others see the
    /// user as offline.
    pub async fn set_presence_enabled(&self, enabled: bool) -> Result<(), ApiError> {
        let form = [("presence_enabled", enabled.to_string())];
        self.send_ok(self.authed(Method::PATCH, "settings")?.form(&form))
            .await
    }

    /// `POST /users/me/status`: replaces the user's status, text and emoji. An empty one clears it.
    pub async fn update_user_status(&self, status: &UserStatusDto) -> Result<(), ApiError> {
        self.send_ok(
            self.authed(Method::POST, "users/me/status")?
                .form(&status.to_form()),
        )
        .await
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
        self.send_ok(self.authed(Method::POST, "messages/flags")?.form(&form))
            .await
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
        self.send_ok(self.authed(Method::POST, "user_topics")?.form(&form))
            .await
    }

    /// `POST /users/me/subscriptions`: subscribes the user to the Channel called `name`. The
    /// server creates a Channel that does not exist, if the user may do that.
    pub async fn subscribe_channel(&self, name: &str) -> Result<(), ApiError> {
        let form = [
            ("subscriptions", json!([{"name": name}]).to_string()),
            // Zulip's default. With `false`, a refusal comes back as a success that lists the
            // Channel under `unauthorized`.
            ("authorization_errors_fatal", "true".to_owned()),
        ];
        self.send_ok(
            self.authed(Method::POST, "users/me/subscriptions")?
                .form(&form),
        )
        .await
    }

    /// `DELETE /users/me/subscriptions`: unsubscribes the user from the Channel called `name`.
    pub async fn unsubscribe_channel(&self, name: &str) -> Result<(), ApiError> {
        let form = [("subscriptions", json!([name]).to_string())];
        self.send_ok(
            self.authed(Method::DELETE, "users/me/subscriptions")?
                .form(&form),
        )
        .await
    }

    /// `POST /users/me/subscriptions/properties`: mutes or unmutes a Channel the user is
    /// subscribed to.
    pub async fn set_channel_muted(&self, channel_id: u64, muted: bool) -> Result<(), ApiError> {
        let data = json!([{"stream_id": channel_id, "property": "is_muted", "value": muted}]);
        let form = [("subscription_data", data.to_string())];
        self.send_ok(
            self.authed(Method::POST, "users/me/subscriptions/properties")?
                .form(&form),
        )
        .await
    }

    /// `POST /users/me/subscriptions/properties`: changes the `#rrggbb` color of a Channel the
    /// user is subscribed to.
    pub async fn set_channel_color(&self, channel_id: u64, color: &str) -> Result<(), ApiError> {
        let data = json!([{"stream_id": channel_id, "property": "color", "value": color}]);
        let form = [("subscription_data", data.to_string())];
        self.send_ok(
            self.authed(Method::POST, "users/me/subscriptions/properties")?
                .form(&form),
        )
        .await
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
        self.send_ok(self.authed(Method::POST, "submessage")?.form(&form))
            .await
    }

    pub async fn create_reminder(&self, message_id: u64, deliver_at: i64) -> Result<(), ApiError> {
        let form = [
            ("message_id", message_id.to_string()),
            ("scheduled_delivery_timestamp", deliver_at.to_string()),
        ];
        self.send_ok(self.authed(Method::POST, "reminders")?.form(&form))
            .await
    }

    /// `POST /scheduled_messages`.
    pub async fn create_scheduled_message(
        &self,
        req: &SendMessageRequest,
        deliver_at: i64,
    ) -> Result<(), ApiError> {
        let form = scheduled_message_form(req, deliver_at);
        self.send_ok(self.authed(Method::POST, "scheduled_messages")?.form(&form))
            .await
    }
}

fn scheduled_message_form(
    req: &SendMessageRequest,
    deliver_at: i64,
) -> Vec<(&'static str, String)> {
    let mut form = req.to_form();
    form.retain(|(k, _)| matches!(*k, "type" | "to" | "topic" | "content"));
    form.push(("scheduled_delivery_timestamp", deliver_at.to_string()));
    form
}

/// The settings both HTTP clients share. No redirects, bounded idle pool, and no proxy for a
/// loopback `realm`: reqwest would otherwise send `http://localhost` requests through `http_proxy`.
fn http_builder(loopback: bool) -> reqwest::ClientBuilder {
    let builder = reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(CONNECT_TIMEOUT)
        .pool_max_idle_per_host(POOL_MAX_IDLE_PER_HOST)
        .pool_idle_timeout(POOL_IDLE_TIMEOUT)
        .https_only(false)
        .redirect(reqwest::redirect::Policy::none());
    if loopback {
        builder.no_proxy()
    } else {
        builder
    }
}

fn build_http(loopback: bool) -> Result<reqwest::Client, ApiError> {
    http_builder(loopback)
        .timeout(REQUEST_TIMEOUT)
        .build()
        .map_err(ApiError::from)
}

/// `read` limits the wait for each piece of a response, and `transfer` the whole request.
fn build_media_http(
    loopback: bool,
    read: Duration,
    transfer: Duration,
) -> Result<reqwest::Client, ApiError> {
    http_builder(loopback)
        .read_timeout(read)
        .timeout(transfer)
        .build()
        .map_err(ApiError::from)
}

/// The timeout for uploading `len` bytes: [`REQUEST_TIMEOUT`] plus the time they take at
/// [`MIN_UPLOAD_RATE`]. reqwest's read timeout cannot serve here, since it also runs while the
/// request body is being sent.
fn upload_timeout(len: usize) -> Duration {
    REQUEST_TIMEOUT.saturating_add(Duration::from_secs(len as u64 / MIN_UPLOAD_RATE))
}

fn redirect_error(status: StatusCode) -> ApiError {
    ApiError::Redirect {
        status: status.as_u16(),
    }
}

/// `Retry-After` in seconds. The HTTP-date form is ignored.
fn retry_after_header(resp: &Response) -> Option<u64> {
    let value = resp.headers().get(reqwest::header::RETRY_AFTER)?;
    value.to_str().ok()?.trim().parse().ok()
}

/// The error for a media answer that is not a success. The body is read only where it changes
/// the error: to tell Zulip's own 401 from a proxy's, and for the `retry-after` of a 429.
async fn media_error(resp: Response) -> ApiError {
    let status = resp.status();
    if status.is_redirection() {
        return redirect_error(status);
    }
    let retry_header = retry_after_header(&resp);
    let body = match status {
        StatusCode::UNAUTHORIZED | StatusCode::TOO_MANY_REQUESTS => {
            let bytes = read_body_limited(resp, MAX_MEDIA_ERROR_BYTES).await;
            bytes.ok().and_then(|b| serde_json::from_slice(&b).ok())
        }
        _ => None,
    };
    map_error(status, body, retry_header)
}

/// Reads a response body of at most `limit` bytes. A larger `Content-Length` is refused before
/// reading, and a body without one stops at the first chunk that crosses the limit.
async fn read_body_limited(mut resp: Response, limit: usize) -> Result<Vec<u8>, ApiError> {
    let too_large = || ApiError::BodyTooLarge { limit };
    if resp.content_length().is_some_and(|len| len > limit as u64) {
        return Err(too_large());
    }
    let initial = resp
        .content_length()
        .map(|len| (len as usize).min(limit).min(MAX_BODY_PREALLOC_BYTES))
        .unwrap_or(0);
    let mut body = Vec::with_capacity(initial);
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
        StatusCode::UNAUTHORIZED => {
            if body.is_some_and(|b| b.result.as_deref() == Some("error")) {
                ApiError::Unauthorized
            } else {
                ApiError::ProxyUnauthorized
            }
        }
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
            assert!(
                matches!(err, ApiError::Redirect { status: s } if status.starts_with(&s.to_string())),
                "{status}: {err:?}"
            );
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
                    !ok && matches!(err, ApiError::BodyTooLarge { limit: 1000 }),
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
            "https://chat.example.com",
            "https://zune-dev.localhost/",
            "https://203.0.113.9/",
        ] {
            assert!(normalize_realm_url(Url::parse(ok)?).is_ok(), "{ok}");
        }
        for bad in [
            "http://chat.example.com",
            "http://localhost.example.com/",
            "http://foo.localhost/",
            "http://zune-dev.localhost:19980",
            "http://localhost./",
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
            result: None,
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
            result: None,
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
            result: None,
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
            result: None,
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

    #[tokio::test]
    async fn only_a_zulip_error_body_confirms_a_401() -> Result<(), Box<dyn Error>> {
        const ZULIP: &str =
            r#"{"result":"error","msg":"Invalid API key","code":"INVALID_API_KEY"}"#;
        for (body, confirmed) in [
            (ZULIP, true),
            (
                "<html><body>401 Authorization Required</body></html>",
                false,
            ),
            (r#"{"error":"login required"}"#, false),
            ("", false),
        ] {
            for media in [false, true] {
                let response = format!(
                    "HTTP/1.1 401 Unauthorized\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let (addr, server) = serve_once(response.into_bytes())?;
                let client = loopback_client(addr)?;
                let err = if media {
                    client
                        .fetch_authorized_bytes("/user_uploads/1/a.png")
                        .await
                        .err()
                } else {
                    client.get_events_now("q", -1).await.err()
                };
                server.join().map_err(|_| "server thread panicked")?;
                let matched = match err {
                    Some(ApiError::Unauthorized) => confirmed,
                    Some(ApiError::ProxyUnauthorized) => !confirmed,
                    _ => false,
                };
                assert!(matched, "{body:?} media={media}: {err:?}");
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn media_rate_limits_carry_retry_after() -> Result<(), Box<dyn Error>> {
        for (header, body) in [
            ("Retry-After: 7\r\n", ""),
            ("", r#"{"result":"error","retry-after":6.2}"#),
        ] {
            let response = format!(
                "HTTP/1.1 429 Too Many Requests\r\n{header}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let (addr, server) = serve_once(response.into_bytes())?;
            let err = loopback_client(addr)?
                .fetch_authorized_bytes("/user_uploads/1/a.png")
                .await
                .err();
            server.join().map_err(|_| "server thread panicked")?;
            assert!(
                matches!(
                    err,
                    Some(ApiError::RateLimited {
                        retry_after_secs: Some(7)
                    })
                ),
                "{err:?}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn get_events_now_asks_the_server_not_to_block() -> Result<(), Box<dyn Error>> {
        let body = r#"{"result":"success","msg":"","events":[]}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let (addr, server) = serve_once(response.into_bytes())?;
        let events = loopback_client(addr)?.get_events_now("q:1", 7).await?;
        assert!(events.events.is_empty());
        let request = server.join().map_err(|_| "server thread panicked")?;
        let request = String::from_utf8_lossy(&request);
        let line = request.lines().next().unwrap_or_default();
        assert!(
            line.starts_with("GET /api/v1/events?")
                && line.contains("last_event_id=7")
                && line.contains("dont_block=true"),
            "{line}"
        );
        Ok(())
    }

    /// A client with credentials for a server on `addr`.
    fn loopback_client(addr: SocketAddr) -> Result<ZulipClient, Box<dyn Error>> {
        Ok(ZulipClient::new(Credentials {
            realm_url: Url::parse(&format!("http://{addr}/"))?,
            username: "tester@zune.test".to_owned(),
            api_key: SecretString::new("k"),
        })?)
    }

    #[test]
    fn transfer_timeouts_leave_room_for_slow_links() -> Result<(), Box<dyn Error>> {
        const MEGABIT_PER_SEC: u64 = 1_000_000 / 8;
        let at_one_megabit = |bytes: usize| Duration::from_secs(bytes as u64 / MEGABIT_PER_SEC);
        assert!(MEDIA_TRANSFER_TIMEOUT > at_one_megabit(MAX_MEDIA_RESPONSE_BYTES));

        let client = loopback_client(SocketAddr::from(([127, 0, 0, 1], 9)))?;
        for (path, len, at_least, at_most) in [
            ("user_uploads", 0, REQUEST_TIMEOUT, REQUEST_TIMEOUT),
            (
                "user_uploads",
                25 << 20,
                at_one_megabit(25 << 20) * 2,
                Duration::from_secs(600),
            ),
            (
                "users/me/avatar",
                5 << 20,
                at_one_megabit(5 << 20) * 2,
                Duration::from_secs(200),
            ),
        ] {
            let request = client
                .upload_request(path, "a.bin", vec![0; len])?
                .build()?;
            let timeout = request
                .timeout()
                .copied()
                .ok_or("upload without a timeout")?;
            assert!(
                (at_least..=at_most).contains(&timeout),
                "{path} {len}: {timeout:?}"
            );
        }

        // Ordinary calls keep the client's own 60 s, and an upload does not run into a read
        // timeout, which reqwest also counts while the request body is still going out.
        let request = client.authed(Method::GET, "messages")?.build()?;
        assert_eq!(request.timeout(), None);
        let api = format!("{:?}", client.http);
        assert!(
            api.contains("TotalTimeout: 60s") && !api.contains("read_timeout"),
            "{api}"
        );
        let media = format!("{:?}", client.media_http);
        assert!(
            media.contains("TotalTimeout: 600s") && media.contains("read_timeout: 60s"),
            "{media}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn media_downloads_end_when_bytes_stop_not_when_they_are_slow()
    -> Result<(), Box<dyn Error>> {
        let read = Duration::from_millis(600);
        for stall in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0")?;
            let addr = listener.local_addr()?;
            let server = thread::spawn(move || -> io::Result<()> {
                let mut stream = accept_within_deadline(&listener)?;
                read_request(&mut stream);
                stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\n\r\n")?;
                // Eight bytes over 1.2 s, twice the read timeout.
                for sent in 0..8 {
                    if stall && sent == 4 {
                        thread::sleep(Duration::from_millis(1500));
                    }
                    stream.write_all(b"x")?;
                    thread::sleep(Duration::from_millis(150));
                }
                Ok(())
            });
            let mut client = loopback_client(addr)?;
            client.media_http = build_media_http(
                is_loopback_host(&client.realm_url),
                read,
                Duration::from_secs(20),
            )?;
            let result = client.fetch_authorized_bytes("/user_uploads/1/a.png").await;
            // A client that gave up closes the socket, so the server may fail to write.
            let _ = server.join().map_err(|_| "server thread panicked")?;
            if stall {
                assert!(matches!(result, Err(ApiError::Transport(_))), "{result:?}");
            } else {
                assert_eq!(result?, b"xxxxxxxx");
            }
        }
        Ok(())
    }

    const PROXY_TEST_REALM: &str = "ZAPI_PROXY_TEST_REALM";

    /// The child half of `a_loopback_realm_ignores_http_proxy`. It does nothing without the
    /// realm URL in the environment, as in a normal test run.
    #[tokio::test]
    async fn proxy_child_fetches_from_the_realm() -> Result<(), Box<dyn Error>> {
        let Ok(realm) = std::env::var(PROXY_TEST_REALM) else {
            return Ok(());
        };
        let client = ZulipClient::new(Credentials {
            realm_url: Url::parse(&realm)?,
            username: "tester@zune.test".to_owned(),
            api_key: SecretString::new("k"),
        })?;
        client.get_events_now("q", -1).await?;
        assert_eq!(
            client.fetch_authorized_bytes("/user_uploads/1/a").await?,
            b"ok"
        );
        Ok(())
    }

    /// Runs the test above in a child process, because `http_proxy` is read from the
    /// environment and changing this process's environment would affect the other tests.
    #[test]
    fn a_loopback_realm_ignores_http_proxy() -> Result<(), Box<dyn Error>> {
        let origin = TcpListener::bind("127.0.0.1:0")?;
        let proxy = TcpListener::bind("127.0.0.1:0")?;
        proxy.set_nonblocking(true)?;
        let realm = format!("http://{}/", origin.local_addr()?);
        let proxy_url = format!("http://{}/", proxy.local_addr()?);
        let server = thread::spawn(move || -> io::Result<()> {
            for body in [r#"{"result":"success","msg":"","events":[]}"#, "ok"] {
                let mut stream = accept_within_deadline(&origin)?;
                read_request(&mut stream);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes())?;
            }
            Ok(())
        });
        let output = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "client::tests::proxy_child_fetches_from_the_realm",
            ])
            .env(PROXY_TEST_REALM, &realm)
            .env("http_proxy", &proxy_url)
            .env("HTTP_PROXY", &proxy_url)
            .env("ALL_PROXY", &proxy_url)
            .env_remove("NO_PROXY")
            .env_remove("no_proxy")
            .output()?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{stdout}");
        assert!(
            stdout.contains("1 passed"),
            "the child ran no test: {stdout}"
        );
        server.join().map_err(|_| "server thread panicked")??;
        match proxy.accept() {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            other => panic!("the proxy was contacted: {other:?}"),
        }
        Ok(())
    }

    #[test]
    fn authorized_media_url_rejects_whitespace_and_control_characters()
    -> Result<(), Box<dyn std::error::Error>> {
        let realm: Url = "https://chat.zune.test/".parse()?;
        for bad in [
            "/user_uploads/1\n/a.png",
            "/user_uploads/1\r\n/a.png",
            "/user_uploads/1\t/a.png",
            " /user_uploads/1/a.png",
            "/user_uploads/1/a.png ",
            "/user_uploads/1/a\0.png",
            "/user_uploads/1/a\x7f.png",
        ] {
            assert!(
                !ZulipClient::is_authorized_media_url(&realm, bad),
                "{bad:?}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn anonymous_client_rejects_fetch_authorized_bytes_without_request()
    -> Result<(), Box<dyn std::error::Error>> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let realm: Url = format!("http://{}/", listener.local_addr()?).parse()?;
        let client = ZulipClient::anonymous(realm)?;
        let res = client.fetch_authorized_bytes("/user_uploads/1/a.png").await;
        assert!(matches!(res, Err(ApiError::Unauthorized)), "{res:?}");
        assert!(matches!(
            listener.accept(),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock
        ));
        Ok(())
    }

    #[test]
    fn map_error_429_handles_edge_retry_after_values() -> Result<(), Box<dyn Error>> {
        let parse = |retry: serde_json::Value| -> Result<ApiError, Box<dyn Error>> {
            let body: ErrorBody = serde_json::from_value(serde_json::json!({
                "result": "error",
                "msg": "rate limited",
                "retry-after": retry
            }))?;
            Ok(map_error(
                reqwest::StatusCode::TOO_MANY_REQUESTS,
                Some(body),
                None,
            ))
        };
        assert!(matches!(
            parse(serde_json::json!(-5.0))?,
            ApiError::RateLimited {
                retry_after_secs: Some(0)
            }
        ));
        assert!(matches!(
            parse(serde_json::json!(1e30))?,
            ApiError::RateLimited {
                retry_after_secs: Some(u64::MAX)
            }
        ));
        assert!(matches!(
            parse(serde_json::Value::Null)?,
            ApiError::RateLimited {
                retry_after_secs: None
            }
        ));
        assert!(matches!(
            map_error(reqwest::StatusCode::TOO_MANY_REQUESTS, None, None),
            ApiError::RateLimited {
                retry_after_secs: None
            }
        ));
        Ok(())
    }

    #[test]
    fn scheduled_message_form_sets_delivery_timestamp_and_omits_send_only_fields() {
        let req = SendMessageRequest {
            to: crate::MessageDestination::Channel {
                channel_id: 7,
                topic: "updates".to_owned(),
            },
            content: "hello later".to_owned(),
            queue_id: Some("q1".to_owned()),
            local_id: Some("l1".to_owned()),
            read_by_sender: Some(true),
            idempotency_key: Some("idem".to_owned()),
        };
        let form = scheduled_message_form(&req, 1_900_000_000);
        assert_eq!(
            form,
            vec![
                ("type", "channel".to_owned()),
                ("to", "7".to_owned()),
                ("topic", "updates".to_owned()),
                ("content", "hello later".to_owned()),
                ("scheduled_delivery_timestamp", "1900000000".to_owned()),
            ]
        );
    }

    #[tokio::test]
    async fn set_channel_color_posts_subscription_property() -> Result<(), Box<dyn Error>> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server = tokio::spawn(async move {
            let Ok((mut sock, _)) = listener.accept().await else {
                return String::new();
            };
            let mut buf = vec![0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            let resp_body = r#"{"result":"success","msg":""}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                resp_body.len(),
                resp_body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            req
        });
        let realm: Url = format!("http://{addr}/").parse()?;
        let client = ZulipClient::new(Credentials {
            realm_url: realm,
            username: "bot@example.com".to_owned(),
            api_key: SecretString::new("secret".to_owned()),
        })?;
        client.set_channel_color(42, "#4f8de4").await?;
        let raw_request = server.await?;
        assert!(
            raw_request.starts_with("POST /api/v1/users/me/subscriptions/properties "),
            "{raw_request}"
        );
        let body = raw_request.split("\r\n\r\n").nth(1).unwrap_or("");
        let decoded: Vec<(String, String)> = url::form_urlencoded::parse(body.as_bytes())
            .into_owned()
            .collect();
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].0, "subscription_data");
        let parsed: serde_json::Value = serde_json::from_str(&decoded[0].1)?;
        assert_eq!(
            parsed,
            json!([{"stream_id": 42, "property": "color", "value": "#4f8de4"}])
        );
        Ok(())
    }
}
