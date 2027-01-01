//! Mock Zulip server with fault injection for Piluz tests.
//!
//! [`MockServer::spawn`] starts an HTTP/1.1 server on a local port. It answers the endpoints
//! `zapi::ZulipClient` calls, replays fixtures, and injects faults (dropped connections,
//! error statuses, rate limits, delays, queue expiry, out-of-order events, whole-server
//! blackouts). Helpers such as [`MockServer::post_as`] and [`MockServer::edit_message`] change
//! server state the way other users and clients would and queue the matching events. The
//! `zmock` binary wraps the same server for manual runs.
//!
//! The server never logs request data: credentials, `Authorization` headers, emails, and
//! message bodies stay inside the process.

#![forbid(unsafe_code)]

mod fixtures;
mod http;
mod server;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinSet;
use url::Url;

pub use fixtures::{Fixtures, RegisterOverrides, channel_message, direct_message};
pub use server::{PresenceRequest, PublicEmojiRequest, Reminder, SendRequest};

use server::{Outcome, Post, PublicEmoji, Reaction, Shared, State};

/// `zulip_feature_level` of Zulip 13.5.
pub const FEATURE_LEVEL_13_5: u32 = 517;
/// `zulip_feature_level` of Zulip 9.0, the supported floor.
pub const FEATURE_LEVEL_9_0: u32 = 277;
/// `zulip_feature_level` of Zulip 8.0, which Piluz rejects.
pub const FEATURE_LEVEL_8_0: u32 = 237;

#[derive(Debug, thiserror::Error)]
pub enum MockError {
    #[error("unknown command {0:?}; try --help")]
    UnknownCommand(String),
    #[error("invalid argument: {0}")]
    Usage(String),
    #[error("canned response does not match zapi types: {0}")]
    Schema(String),
    #[error("fixture error: {0}")]
    Fixture(String),
    #[error("io error: {0}")]
    Io(String),
    #[error("unknown event queue")]
    UnknownQueue,
}

/// A fault applied to a request, consumed in the order pushed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    /// Close the socket after reading the request, without answering.
    DropConnection,
    /// Handle the request normally, then close the socket instead of answering, as a connection
    /// lost at the worst moment does.
    LoseAnswer,
    /// Answer with this status and a Zulip-style JSON error body.
    Status(u16),
    HeldStatus(u16),
    /// Answer 400 `BAD_REQUEST`, as Zulip does when it refuses a request about a message.
    BadRequest,
    /// Answer with this status and an HTML body, as a reverse proxy in front of Zulip would.
    GatewayStatus(u16),
    /// Answer 302 with this `Location`, as a proxy does to show a maintenance or sign-in page.
    Redirect {
        location: String,
    },
    /// Answer 429 with a `Retry-After` header and a `retry-after` body field.
    RateLimit {
        retry_after_secs: u64,
    },
    /// Wait, then handle the request normally.
    Delay(Duration),
    /// Answer the next `GET /events` with HTTP 400 `BAD_EVENT_QUEUE_ID`, whatever the queue.
    BadEventQueueId,
    /// Return the events of the next non-empty `GET /events` response in reverse order.
    OutOfOrderEvents,
}

/// Server settings. Build with [`MockConfig::new`] and adjust the public fields.
#[derive(Debug, Clone)]
pub struct MockConfig {
    pub addr: SocketAddr,
    pub feature_level: u32,
    pub version: String,
    pub username: String,
    pub password: String,
    pub api_key: String,
    pub user_id: u64,
    /// How long `GET /events` waits for events before returning an empty list.
    pub poll_wait: Duration,
    /// Browser SSO options reported by `GET /server_settings`. Empty by default; when set,
    /// they replace whatever the server settings fixture lists.
    pub external_authentication_methods: Vec<zapi::ExternalAuthMethod>,
    /// Makes `POST /register` report that presence is disabled. False keeps the fixture's value,
    /// or false. The presence endpoint answers either way.
    pub realm_presence_disabled: bool,
    /// `user_settings.presence_enabled` in the `POST /register` body. False is invisible mode.
    pub user_presence_enabled: bool,
    /// The Organization's logo, in `POST /register` as `realm_icon_url` and in
    /// `GET /server_settings` as `realm_icon`. `None` keeps the fixture's, or leaves both out.
    pub realm_icon_url: Option<String>,
    /// `realm_icon_source` in the `POST /register` body: `U` for an upload, `G` for Gravatar.
    /// `None` keeps the fixture's, or leaves it out.
    pub realm_icon_source: Option<String>,
    /// Makes `POST /register` report `realm_avatar_changes_disabled`, and has both
    /// `/users/me/avatar` requests refused. False keeps the fixture's value, or leaves it out.
    pub realm_avatar_changes_disabled: bool,
    /// Replaces the value in the `POST /register` body. `None` keeps the fixture's, or 200.
    pub server_presence_offline_threshold_seconds: Option<u64>,
    /// Replaces the value in the `POST /register` body. `None` keeps the fixture's, or 60.
    pub server_presence_ping_interval_seconds: Option<u64>,
    pub fixtures: Fixtures,
}

impl MockConfig {
    pub fn new(feature_level: u32) -> Self {
        Self {
            addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            feature_level,
            version: version_for(feature_level).to_owned(),
            username: "tester@zune.test".to_owned(),
            password: "mock-password".to_owned(),
            // 32 printable characters, like a real Zulip API key, so SSO callbacks can carry it.
            api_key: "mock-api-key-0123456789abcdefghi".to_owned(),
            user_id: fixtures::SELF_USER_ID,
            poll_wait: Duration::from_secs(2),
            external_authentication_methods: Vec::new(),
            realm_presence_disabled: false,
            user_presence_enabled: true,
            realm_icon_url: None,
            realm_icon_source: None,
            realm_avatar_changes_disabled: false,
            server_presence_offline_threshold_seconds: None,
            server_presence_ping_interval_seconds: None,
            fixtures: Fixtures::default(),
        }
    }
}

impl Default for MockConfig {
    fn default() -> Self {
        Self::new(FEATURE_LEVEL_13_5)
    }
}

fn version_for(feature_level: u32) -> &'static str {
    match feature_level {
        ..=237 => "8.0",
        238..=277 => "9.0",
        _ => "13.5",
    }
}

/// A running mock server. Dropping it stops the server; [`MockServer::shutdown`] also waits
/// for the accept loop to finish.
pub struct MockServer {
    addr: SocketAddr,
    shared: Arc<Shared>,
    stop: watch::Sender<bool>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl MockServer {
    /// Binds `config.addr` (port 0 picks a free port) and starts serving.
    pub async fn spawn(config: MockConfig) -> Result<Self, MockError> {
        let listener = TcpListener::bind(config.addr)
            .await
            .map_err(|e| MockError::Io(format!("bind: {}", e.kind())))?;
        let addr = listener
            .local_addr()
            .map_err(|e| MockError::Io(format!("local_addr: {}", e.kind())))?;
        let (stop, stop_rx) = watch::channel(false);
        let shared = Arc::new(Shared::new(
            State::new(config, format!("http://{addr}")),
            stop_rx.clone(),
        ));
        let task = tokio::spawn(accept_loop(listener, shared.clone(), stop_rx));
        Ok(Self {
            addr,
            shared,
            stop,
            task: Some(task),
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The realm URL, e.g. `http://127.0.0.1:41233/`.
    pub fn url(&self) -> Url {
        // A socket address always forms a valid http URL.
        Url::parse(&format!("http://{}/", self.addr)).unwrap_or_else(|_| {
            Url::parse("http://127.0.0.1/").unwrap_or_else(|_| unreachable!("static URL"))
        })
    }

    /// Credentials for the mock Account, ready for `zapi::ZulipClient::new`.
    pub fn credentials(&self) -> zapi::Credentials {
        let st = self.shared.lock();
        zapi::Credentials {
            realm_url: self.url(),
            username: st.config.username.clone(),
            api_key: zapi::SecretString::new(st.config.api_key.clone()),
        }
    }

    /// The mock Account's username and password, for `fetch_api_key` tests.
    pub fn login(&self) -> (String, zapi::SecretString) {
        let st = self.shared.lock();
        (
            st.config.username.clone(),
            zapi::SecretString::new(st.config.password.clone()),
        )
    }

    /// The `zulip://login` URL a Zulip server redirects the browser to at the end of a
    /// `mobile_flow_otp` SSO login: the mock Account's API key encrypted with `otp_hex` (as
    /// sent in `mobile_flow_otp`), its email and user id, and this server's realm URL.
    ///
    /// If `otp_hex` is not 64 hex characters, or the configured API key is not 32 printable
    /// ASCII characters, `otp_encrypted_api_key` is left empty, which
    /// `zapi::parse_sso_callback` rejects.
    pub fn sso_callback_url(&self, otp_hex: &str) -> String {
        let st = self.shared.lock();
        let encrypted = decode_otp_hex(otp_hex)
            .and_then(|otp| zapi::encrypt_sso_api_key(&st.config.api_key, &otp).ok())
            .unwrap_or_default();
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("otp_encrypted_api_key", &encrypted)
            .append_pair("email", &st.config.username)
            .append_pair("user_id", &st.config.user_id.to_string())
            .append_pair("realm", &st.realm_url)
            .finish();
        format!("zulip://login?{query}")
    }

    /// Queues a fault for the next request, whatever its path.
    pub fn push_fault(&self, fault: Fault) {
        self.shared.lock().push_rule(None, None, None, fault);
    }

    /// Queues a fault for the next request whose path starts with `path_prefix`.
    pub fn push_fault_for(&self, path_prefix: &str, fault: Fault) {
        self.shared
            .lock()
            .push_rule(None, Some(path_prefix.to_owned()), None, fault);
    }

    /// Queues a fault for the next `method` request whose path starts with `path_prefix`, for a
    /// path that other requests in flight may use too, as `/messages` does for history and sends.
    pub fn push_fault_for_method(&self, method: &'static str, path_prefix: &str, fault: Fault) {
        self.shared
            .lock()
            .push_rule(Some(method), Some(path_prefix.to_owned()), None, fault);
    }

    pub fn push_fault_for_message_search(&self, fault: Fault) {
        self.push_fault_for_messages_narrowed_by("search", fault);
    }

    pub fn push_fault_for_messages_of_one_sender(&self, fault: Fault) {
        self.push_fault_for_messages_narrowed_by("sender", fault);
    }

    fn push_fault_for_messages_narrowed_by(&self, operator: &'static str, fault: Fault) {
        let messages = Some("/api/v1/messages".to_owned());
        self.shared
            .lock()
            .push_rule(Some("GET"), messages, Some(operator), fault);
    }

    /// Queues a fault for the next `POST /messages`, whatever is fetched meanwhile.
    pub fn push_send_fault(&self, fault: Fault) {
        self.shared.lock().push_send_rule(fault);
    }

    pub fn clear_faults(&self) {
        self.shared.lock().clear_rules();
    }

    pub fn end_running_delays(&self) {
        self.shared.end_running_delays();
    }

    /// Appends events to a queue, assigning ids. Returns the assigned ids.
    pub fn enqueue_events(
        &self,
        queue_id: &str,
        events: Vec<Value>,
    ) -> Result<Vec<i64>, MockError> {
        let ids = self
            .shared
            .lock()
            .enqueue(queue_id, events)
            .ok_or(MockError::UnknownQueue)?;
        self.shared.notify();
        Ok(ids)
    }

    /// Marks a queue expired: later `GET /events` calls get `BAD_EVENT_QUEUE_ID`.
    /// Returns false when the queue does not exist.
    pub fn expire_queue(&self, queue_id: &str) -> bool {
        let found = match self.shared.lock().queues.get_mut(queue_id) {
            Some(queue) => {
                queue.expired = true;
                true
            }
            None => false,
        };
        self.shared.notify();
        found
    }

    /// Ids of queues created by `POST /register` that are still live.
    pub fn live_queues(&self) -> Vec<String> {
        self.shared
            .lock()
            .queues
            .iter()
            .filter(|(_, q)| !q.expired)
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Adds a message object to the history served by `GET /messages`.
    pub fn add_message(&self, message: Value) {
        self.shared.lock().add_message(message);
    }

    /// Serves `bytes` at `/user_uploads/<path>`.
    pub fn add_upload(&self, path: &str, bytes: Vec<u8>) {
        self.shared
            .lock()
            .uploads
            .insert(format!("/user_uploads/{path}"), bytes);
    }

    /// Serves `bytes` at `/user_avatars/<path>`, with credentials only. Zulip keeps the logo of
    /// an Organization there, too.
    pub fn add_avatar(&self, path: &str, bytes: Vec<u8>) {
        self.shared
            .lock()
            .uploads
            .insert(format!("/user_avatars/{path}"), bytes);
    }

    /// Serves `bytes` at `/public_emoji/<path>` without asking for credentials, as a CDN would.
    pub fn add_public_emoji(&self, path: &str, bytes: Vec<u8>) {
        self.put_public_emoji(path, PublicEmoji::Bytes(bytes));
    }

    /// Answers `/public_emoji/<path>` with an HTTP 302 redirect to `location`.
    pub fn add_public_emoji_redirect(&self, path: &str, location: &str) {
        self.put_public_emoji(path, PublicEmoji::Redirect(location.to_owned()));
    }

    fn put_public_emoji(&self, path: &str, emoji: PublicEmoji) {
        self.shared
            .lock()
            .public_emoji
            .insert(format!("/public_emoji/{path}"), emoji);
    }

    /// Every request received under `/public_emoji/`, oldest first.
    pub fn public_emoji_requests(&self) -> Vec<PublicEmojiRequest> {
        self.shared.lock().public_emoji_requests.clone()
    }

    pub fn reminders(&self) -> Vec<Reminder> {
        self.shared.lock().reminders.clone()
    }

    /// One-shot fault rules not yet consumed by a request.
    pub fn pending_faults(&self) -> usize {
        self.shared.lock().pending_faults()
    }

    /// Starts or ends a blackout.
    ///
    /// While `Some(fault)` is set, every request on every path gets `fault` and the one-shot
    /// rules from [`MockServer::push_fault`] stay queued. `GET /events` calls already waiting
    /// are woken and end with the same fault, so a long-poll does not outlive the start of
    /// an outage. Per fault:
    ///
    /// - `DropConnection`, `Status`, `GatewayStatus`, `Redirect`, and `RateLimit` answer every
    ///   request that way.
    /// - `BadEventQueueId` answers every request, `POST /register` included, with HTTP 400
    ///   `BAD_EVENT_QUEUE_ID`.
    /// - `Delay` delays every new request and then serves it normally; waiting long-polls
    ///   are left alone.
    /// - `OutOfOrderEvents` has no meaning for a whole server, so it answers HTTP 503.
    ///
    /// `None` restores normal service. Queues keep their events through a blackout; pair it
    /// with [`MockServer::expire_all_queues`] to model the server dropping them.
    pub fn set_blackout(&self, fault: Option<Fault>) {
        self.shared.lock().blackout = fault;
        self.shared.notify();
    }

    /// Starts or ends a fault for every `GET /events` that waits for events, as from a gateway
    /// that refuses long requests. Polls with `dont_block=true` and all other requests are served
    /// normally. Long-polls already waiting end with the same fault, except for `Delay`. A
    /// blackout takes precedence.
    pub fn set_long_poll_fault(&self, fault: Option<Fault>) {
        self.mutate(|st| st.long_poll_fault = fault);
    }

    /// Marks every queue expired and wakes waiting long-polls, which then get
    /// `BAD_EVENT_QUEUE_ID`.
    pub fn expire_all_queues(&self) {
        self.shared.lock().expire_all();
        self.shared.notify();
    }

    /// Queues `event` on every live queue. Any `id` in it is replaced.
    pub fn broadcast_event(&self, event: Value) {
        self.mutate(|st| st.broadcast(&event));
    }

    /// Queues the `restart` event Zulip sends to every queue after its Tornado process
    /// restarts. The queues themselves survive, as they do on a real server.
    pub fn inject_restart(&self) {
        self.mutate(State::restart);
    }

    /// [`MockServer::inject_restart`] after an upgrade: the event and every later response name
    /// `feature_level`. The version string stays the same.
    pub fn inject_upgrade(&self, feature_level: u32) {
        self.mutate(|st| {
            st.config.feature_level = feature_level;
            st.restart();
        });
    }

    /// Queues `realm_user` with `op: "add"`, as when someone joins the Organization. This and
    /// the other `realm_user` and `stream` helpers only send events: later registrations do
    /// not reflect them.
    pub fn add_realm_user(&self, user_id: u64, full_name: &str, is_bot: bool) {
        self.realm_user_event(
            "add",
            json!({
                "user_id": user_id,
                "full_name": full_name,
                "email": format!("user{user_id}@zune.test"),
                "is_bot": is_bot,
                "is_active": true,
                "avatar_url": null,
            }),
        );
    }

    /// Queues `realm_user` with `op: "update"` for a new name.
    pub fn rename_realm_user(&self, user_id: u64, full_name: &str) {
        self.realm_user_event(
            "update",
            json!({"user_id": user_id, "full_name": full_name}),
        );
    }

    /// Queues `realm_user` with `op: "update"` for a new avatar.
    pub fn set_avatar(&self, user_id: u64, url: &str) {
        self.realm_user_event("update", json!({"user_id": user_id, "avatar_url": url}));
    }

    /// Queues `realm_user` with `op: "update"` for a deactivation or reactivation.
    pub fn set_realm_user_active(&self, user_id: u64, is_active: bool) {
        self.realm_user_event(
            "update",
            json!({"user_id": user_id, "is_active": is_active}),
        );
    }

    /// Queues `realm_user` with `op: "remove"`.
    pub fn remove_realm_user(&self, user_id: u64, full_name: &str) {
        self.realm_user_event(
            "remove",
            json!({"user_id": user_id, "full_name": full_name}),
        );
    }

    fn realm_user_event(&self, op: &str, person: Value) {
        self.broadcast_event(json!({"type": "realm_user", "op": op, "person": person}));
    }

    /// Adds a Channel that the mock user can see and is not subscribed to, and queues `stream` with
    /// `op: "create"`. Later registrations list it under `never_subscribed`, and
    /// `POST /users/me/subscriptions` accepts it unless it is `invite_only`.
    pub fn add_channel(&self, channel_id: u64, name: &str, description: &str, invite_only: bool) {
        self.mutate(|st| st.add_channel(channel_id, name, description, invite_only));
    }

    /// Changes the Organization's logo and queues the `realm` event for it. Later registrations
    /// report it.
    pub fn set_realm_icon(&self, icon_url: &str, icon_source: &str) {
        self.mutate(|st| {
            st.config.realm_icon_url = Some(icon_url.to_owned());
            st.config.realm_icon_source = Some(icon_source.to_owned());
            st.broadcast(&json!({
                "type": "realm",
                "op": "update_dict",
                "property": "icon",
                "data": {"icon_url": icon_url, "icon_source": icon_source},
            }));
        });
    }

    /// Changes whether profile pictures may be changed and queues the `realm` event for it. Later
    /// registrations report it.
    pub fn set_avatar_changes_disabled(&self, disabled: bool) {
        self.mutate(|st| {
            st.config.realm_avatar_changes_disabled = disabled;
            st.broadcast(&json!({
                "type": "realm",
                "op": "update",
                "property": "avatar_changes_disabled",
                "value": disabled,
            }));
        });
    }

    /// The image bytes the mock user last uploaded as a profile picture with
    /// `POST /users/me/avatar`, with the filename sent for them. `None` before the first upload
    /// and after a `DELETE`.
    pub fn uploaded_avatar(&self) -> Option<(String, Vec<u8>)> {
        self.shared.lock().uploaded_avatar.clone()
    }

    /// [`add_channel`](Self::add_channel) for a public Channel without a description.
    pub fn create_channel(&self, channel_id: u64, name: &str) {
        self.add_channel(channel_id, name, "", false);
    }

    /// Queues `stream` with `op: "update"`. `name` is the Channel's name before the change;
    /// use `property` `"name"` for a rename and `"is_archived"` to archive. Later registrations
    /// and requests see the new value, if the Channel is one the mock user can see.
    pub fn update_channel(&self, channel_id: u64, name: &str, property: &str, value: Value) {
        self.mutate(|st| st.update_channel(channel_id, name, property, value));
    }

    /// Queues `stream` with `op: "delete"` for one Channel and takes it off the lists.
    pub fn delete_channel(&self, channel_id: u64) {
        self.mutate(|st| st.delete_channel(channel_id));
    }

    /// Runs `f` on the state, then wakes long-polls so queued events go out.
    fn mutate<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        let out = f(&mut self.shared.lock());
        self.shared.notify();
        out
    }

    /// Stores a channel message from `sender_id` with `html` as its rendered content and
    /// `flags` as the mock user's flags, and queues a `message` event on every live queue.
    /// Returns the new message id.
    pub fn post_as(
        &self,
        sender_id: u64,
        sender_name: &str,
        channel_id: u64,
        topic: &str,
        html: &str,
        flags: &[&str],
    ) -> u64 {
        let post = Post {
            sender_id,
            sender_name,
            html,
            flags: flags.iter().map(|f| (*f).to_owned()).collect(),
        };
        self.mutate(|st| st.post_channel(post, channel_id, topic))
    }

    /// Stores a Direct Message from `sender_id` to `recipients` and queues a `message`
    /// event. The sender and the mock user are always among the participants. Returns the
    /// new message id.
    pub fn post_dm_as(
        &self,
        sender_id: u64,
        sender_name: &str,
        recipients: &[u64],
        html: &str,
        flags: &[&str],
    ) -> u64 {
        let post = Post {
            sender_id,
            sender_name,
            html,
            flags: flags.iter().map(|f| (*f).to_owned()).collect(),
        };
        self.mutate(|st| st.post_direct(post, recipients))
    }

    /// Replaces a message's content and `last_edit_timestamp` and queues `update_message`
    /// with `rendering_only: false`. Returns false when the message does not exist.
    pub fn edit_message(&self, message_id: u64, html: &str, edit_timestamp: i64) -> bool {
        self.mutate(|st| st.edit_content(message_id, html, Some(edit_timestamp)))
    }

    /// Replaces a message's content without touching `last_edit_timestamp` and queues
    /// `update_message` with `rendering_only: true`, as Zulip does after re-rendering
    /// (for example once an inline image preview is ready).
    pub fn inject_render_only_update(&self, message_id: u64, html: &str) -> bool {
        self.mutate(|st| st.edit_content(message_id, html, None))
    }

    /// Removes a message and queues `delete_message`. Returns false when it does not exist.
    pub fn delete_message_server(&self, message_id: u64) -> bool {
        self.mutate(|st| st.delete_message(message_id))
    }

    /// Adds `user_id`'s reaction. Returns false when the message does not exist. The
    /// `reaction` event is queued only when the reaction was not already there.
    pub fn add_reaction_as(
        &self,
        message_id: u64,
        user_id: u64,
        emoji_name: &str,
        emoji_code: &str,
        reaction_type: &str,
    ) -> bool {
        let reaction = reaction(user_id, emoji_name, emoji_code, reaction_type);
        self.mutate(|st| st.set_reaction(message_id, true, &reaction))
            .is_some()
    }

    /// Removes `user_id`'s reaction. Returns false when the message does not exist. The
    /// `reaction` event is queued only when the reaction was there.
    pub fn remove_reaction_as(
        &self,
        message_id: u64,
        user_id: u64,
        emoji_name: &str,
        emoji_code: &str,
        reaction_type: &str,
    ) -> bool {
        let reaction = reaction(user_id, emoji_name, emoji_code, reaction_type);
        self.mutate(|st| st.set_reaction(message_id, false, &reaction))
            .is_some()
    }

    /// Queues a `typing` start or stop event from `sender_id` in a channel Topic.
    pub fn send_typing_as(&self, sender_id: u64, channel_id: u64, topic: &str, start: bool) {
        let target = serde_json::json!({
            "message_type": "stream",
            "stream_id": channel_id,
            "topic": topic,
        });
        self.mutate(|st| st.typing(sender_id, start, target));
    }

    /// Appends a submessage (poll or todo widget event) and queues `submessage`. Returns
    /// the new submessage id, or `None` when the message does not exist.
    pub fn append_submessage_as(
        &self,
        message_id: u64,
        sender_id: u64,
        msg_type: &str,
        content: &str,
    ) -> Option<u64> {
        self.mutate(|st| st.append_submessage(message_id, sender_id, msg_type, content))
    }

    /// Sets the mock user's visibility policy for a Topic (0 none, 1 muted, 2 unmuted,
    /// 3 followed) and queues `user_topic`. Later registrations list it in `user_topics`.
    pub fn set_user_topic_server(&self, channel_id: u64, topic: &str, visibility_policy: u8) {
        self.mutate(|st| st.set_user_topic(channel_id, topic, visibility_policy));
    }

    /// Stores when `user_id` was last seen, without an event, as in an Organization too large for
    /// Zulip to send them. `POST /register` and `POST /users/me/presence` report it from now on.
    /// Returns the new `presence_last_update_id`.
    pub fn set_presence(&self, user_id: u64, presence: zapi::UserPresenceDto) -> i64 {
        self.shared.lock().set_presence(user_id, presence)
    }

    /// [`MockServer::set_presence`], and queues a `presence` event in the form servers at the
    /// configured feature level use: `presences` from FL 419 on, else `user_id` with a report per
    /// client.
    pub fn send_presence_as(&self, user_id: u64, presence: zapi::UserPresenceDto) -> i64 {
        self.mutate(|st| {
            let update_id = st.set_presence(user_id, presence);
            st.broadcast_presence(user_id, presence);
            update_id
        })
    }

    /// Forgets when everybody was seen and starts `presence_last_update_id` over, as a server with
    /// a new database would.
    pub fn forget_presence(&self) {
        self.shared.lock().forget_presence();
    }

    /// Every `POST /users/me/presence` that was answered, oldest first. Faulted ones are not
    /// among them.
    pub fn presence_requests(&self) -> Vec<PresenceRequest> {
        self.shared.lock().presence_requests.clone()
    }

    /// Every `POST /messages` that was handled, oldest first, including repeated ones. Faulted
    /// ones are not among them, except those with a lost answer.
    pub fn send_requests(&self) -> Vec<SendRequest> {
        self.shared.lock().send_requests.clone()
    }

    /// The Markdown of every message the mock user sent and nobody deleted, oldest first.
    pub fn sent_contents(&self) -> Vec<String> {
        self.shared.lock().sent_contents()
    }

    /// Changes `realm_presence_disabled` for later registrations.
    pub fn set_realm_presence_disabled(&self, disabled: bool) {
        self.shared.lock().config.realm_presence_disabled = disabled;
    }

    /// Turns the mock user's own presence on or off, as another of their clients would, and queues
    /// `user_settings`. Later registrations report it.
    pub fn set_user_presence_enabled(&self, enabled: bool) {
        self.mutate(|st| st.set_user_presence_enabled(enabled));
    }

    /// Whether the mock user shows their presence.
    pub fn user_presence_enabled(&self) -> bool {
        self.shared.lock().config.user_presence_enabled
    }

    /// Replaces the status of `user_id`, as that user would, and queues `user_status`. Later
    /// registrations report it.
    pub fn set_user_status(&self, user_id: u64, status: zapi::UserStatusDto) {
        self.mutate(|st| st.set_user_status(user_id, status));
    }

    /// The status of `user_id`, empty if they have none.
    pub fn user_status(&self, user_id: u64) -> zapi::UserStatusDto {
        self.shared.lock().user_status(user_id)
    }

    /// Adds or removes a flag on messages as another of the user's clients would, and
    /// queues `update_message_flags`.
    pub fn update_flags_server(&self, ids: &[u64], add: bool, flag: &str) {
        self.mutate(|st| st.apply_flags(ids, add, flag));
    }

    /// Number of requests received, including faulted ones.
    pub fn request_count(&self) -> u64 {
        self.shared.lock().requests
    }

    /// Stops accepting, closes open connections, and waits for the accept loop.
    pub async fn shutdown(mut self) {
        let _ = self.stop.send(true);
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
    }
}

fn reaction(user_id: u64, emoji_name: &str, emoji_code: &str, reaction_type: &str) -> Reaction {
    Reaction {
        user_id,
        emoji_name: emoji_name.to_owned(),
        emoji_code: emoji_code.to_owned(),
        reaction_type: reaction_type.to_owned(),
    }
}

async fn accept_loop(listener: TcpListener, shared: Arc<Shared>, mut stop: watch::Receiver<bool>) {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                if let Ok((stream, _)) = accepted {
                    connections.spawn(serve_connection(stream, shared.clone()));
                }
            }
            _ = stop.changed() => break,
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
        }
    }
    connections.shutdown().await;
}

async fn serve_connection(mut stream: TcpStream, shared: Arc<Shared>) {
    let mut buf = Vec::new();
    loop {
        let req = match http::read_request(&mut stream, &mut buf).await {
            Ok(Some(req)) => req,
            _ => return,
        };
        match shared.handle(&req).await {
            Outcome::Drop => return,
            Outcome::Respond(resp) => {
                let close = req.wants_close();
                if http::write_response(&mut stream, &resp, close)
                    .await
                    .is_err()
                    || close
                {
                    return;
                }
            }
        }
    }
}

/// Decodes the 64 hex characters of a `mobile_flow_otp` value.
fn decode_otp_hex(hex: &str) -> Option<zapi::SsoOtp> {
    let hex = hex.as_bytes();
    if hex.len() != zapi::SSO_OTP_BYTES * 2 {
        return None;
    }
    let mut bytes = [0u8; zapi::SSO_OTP_BYTES];
    for (out, pair) in bytes.iter_mut().zip(hex.as_chunks::<2>().0) {
        // `from_str_radix` alone would accept a leading `+`.
        if !pair.iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        let pair = std::str::from_utf8(pair).ok()?;
        *out = u8::from_str_radix(pair, 16).ok()?;
    }
    Some(zapi::SsoOtp::from_bytes(bytes))
}

/// Validates the canned (or fixture-backed) responses against `zapi` DTOs and returns one
/// report line per response.
pub fn check(config: &MockConfig) -> Result<Vec<String>, MockError> {
    let realm = format!("http://{}", config.addr);
    let mut settings = config.fixtures.server_settings.clone().unwrap_or_else(|| {
        fixtures::canned_server_settings(config.feature_level, &config.version, &realm)
    });
    server::apply_auth_methods(&mut settings, &config.external_authentication_methods);
    let mut register = config
        .fixtures
        .register
        .clone()
        .unwrap_or_else(|| fixtures::canned_register(config.feature_level, &config.version));
    config.fixtures.register_overrides.apply(&mut register);
    let messages = config
        .fixtures
        .messages
        .clone()
        .unwrap_or_else(fixtures::canned_messages);
    let events = if config.fixtures.events.is_empty() {
        Vec::new()
    } else {
        config.fixtures.events.clone()
    };
    fixtures::validate(&settings, &register, &messages, &events)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OTP_HEX: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

    #[test]
    fn decode_otp_hex_requires_strict_hex_digits() {
        let decoded = decode_otp_hex(OTP_HEX).map(|otp| otp.to_hex());
        assert_eq!(
            decoded.as_ref().map(zapi::SecretString::expose_secret),
            Some(OTP_HEX)
        );
        let upper = decode_otp_hex(&OTP_HEX.to_ascii_uppercase()).map(|otp| otp.to_hex());
        assert_eq!(
            upper.as_ref().map(zapi::SecretString::expose_secret),
            Some(OTP_HEX)
        );
        let plus = format!("+a{}", &OTP_HEX[2..]);
        let space = format!(" a{}", &OTP_HEX[2..]);
        let letter = format!("0g{}", &OTP_HEX[2..]);
        for bad in [
            plus.as_str(),
            space.as_str(),
            letter.as_str(),
            &OTP_HEX[..62],
            "",
        ] {
            assert!(decode_otp_hex(bad).is_none(), "{bad:?}");
        }
    }
}
