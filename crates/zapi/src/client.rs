//! Async HTTP client for one Zulip Organization.

use std::fmt;
use std::time::Duration;

use reqwest::{Method, RequestBuilder, StatusCode};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use url::Url;

use crate::error::scrub_server_message;
use crate::types::json_string;
use crate::{
    ApiError, ApiKeyResponse, ChannelTopicsResponse, Credentials, EventsResponse, FlagOp,
    FlagsForNarrowRequest, FlagsForNarrowResponse, GetMessagesQuery, GetMessagesResponse,
    ReactionRequest, RegisterRequest, RegisterResponse, SecretString, SendMessageRequest,
    SendMessageResponse, ServerSettings, TypingRequest, UpdateMessageRequest, UploadResponse,
    check_feature_level,
};

const USER_AGENT: &str = concat!("Zune/", env!("CARGO_PKG_VERSION"));
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// HTTP client for one Organization, optionally authenticated as one Account.
///
/// Cloning is cheap and shares the connection pool.
#[derive(Clone)]
pub struct ZulipClient {
    http: reqwest::Client,
    /// Used by [`ZulipClient::fetch_authorized_bytes`]. Never follows redirects, so the Basic
    /// auth header cannot be replayed to a `Location` on another host or path.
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
    pub fn new(credentials: Credentials) -> Result<Self, ApiError> {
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
        let retry_header = resp
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok());
        let bytes = resp.bytes().await?;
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

    /// Downloads `/user_uploads/...` or `/user_avatars/...` with the Account's credentials.
    ///
    /// `url` may be relative to the realm. Credentials are only sent to the realm's own origin;
    /// any other host or path prefix is refused. Redirects are not followed: a 3xx answer is an
    /// error, and its `Location` (which may carry a signed token) is not reported.
    pub async fn fetch_authorized_bytes(&self, url: &str) -> Result<Vec<u8>, ApiError> {
        let target = self
            .realm_url
            .join(url)
            .map_err(|e| ApiError::InvalidUrl(e.to_string()))?;
        if target.origin() != self.realm_url.origin() {
            return Err(ApiError::InvalidUrl(
                "refusing to send credentials to another origin".to_owned(),
            ));
        }
        let path = target.path();
        if !(path.starts_with("/user_uploads/") || path.starts_with("/user_avatars/")) {
            return Err(ApiError::InvalidUrl(
                "path is not an upload or avatar".to_owned(),
            ));
        }
        let creds = self.credentials.as_ref().ok_or(ApiError::Unauthorized)?;
        let resp = self
            .media_http
            .get(target)
            .basic_auth(&creds.username, Some(creds.api_key.expose_secret()))
            .send()
            .await?;
        let status = resp.status();
        if status.is_redirection() {
            return Err(ApiError::InvalidUrl(format!(
                "refusing to follow HTTP {} redirect with credentials",
                status.as_u16()
            )));
        }
        if !status.is_success() {
            return Err(map_error(status, None, None));
        }
        Ok(resp.bytes().await?.to_vec())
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

/// Requires http(s), drops query and fragment, and ensures a trailing slash so `join` keeps
/// any path prefix the Organization is served under.
fn normalize_realm_url(mut url: Url) -> Result<Url, ApiError> {
    if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
        return Err(ApiError::InvalidUrl(
            "realm URL must be http(s) with a host".to_owned(),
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

fn map_error(status: StatusCode, body: Option<ErrorBody>, retry_header: Option<u64>) -> ApiError {
    let code = body.as_ref().and_then(|b| b.code.clone());
    if code.as_deref() == Some("BAD_EVENT_QUEUE_ID") {
        return ApiError::BadEventQueueId {
            queue_id: body.and_then(|b| b.queue_id).unwrap_or_default(),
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
                .map(|b| scrub_server_message(&b.msg))
                .unwrap_or_default(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
