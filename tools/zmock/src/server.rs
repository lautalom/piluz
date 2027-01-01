//! Shared server state and the endpoint handlers.
//!
//! Nothing here logs. Request bodies, credentials, and message text never leave the process.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tokio::sync::watch;
use tokio::time::Instant;

use crate::fixtures;
use crate::http::{Request, Response};
use crate::{Fault, MockConfig};

const API: &str = "/api/v1";

/// The first feature level with `simplified_presence_events`.
const SIMPLIFIED_PRESENCE_EVENTS: u32 = 419;

/// Shown for the empty Topic to clients that do not send `allow_empty_topic_name=true`
/// (Zulip's default `realm_empty_topic_display_name`).
const EMPTY_TOPIC_DISPLAY_NAME: &str = "general chat";

pub(crate) enum Outcome {
    Respond(Response),
    /// Close the connection without answering.
    Drop,
}

struct Rule {
    method: Option<&'static str>,
    path_prefix: Option<String>,
    narrow_operator: Option<&'static str>,
    /// Only for `POST /messages`.
    send_only: bool,
    fault: Fault,
}

/// Replaces `external_authentication_methods` in a server settings body when `methods` is
/// not empty.
pub(crate) fn apply_auth_methods(settings: &mut Value, methods: &[zapi::ExternalAuthMethod]) {
    if methods.is_empty() {
        return;
    }
    if let Some(obj) = settings.as_object_mut() {
        obj.insert("external_authentication_methods".to_owned(), json!(methods));
    }
}

pub(crate) struct Queue {
    pub events: Vec<Value>,
    pub next_id: i64,
    pub expired: bool,
}

pub(crate) struct State {
    pub config: MockConfig,
    pub realm_url: String,
    pub messages: Vec<Value>,
    next_message_id: u64,
    seed_events: Vec<Value>,
    pub queues: BTreeMap<String, Queue>,
    next_queue: u64,
    pub uploads: HashMap<String, Vec<u8>>,
    /// Files under `/public_emoji/`, keyed by full path.
    pub public_emoji: HashMap<String, PublicEmoji>,
    pub public_emoji_requests: Vec<PublicEmojiRequest>,
    pub reminders: Vec<Reminder>,
    next_upload_id: u64,
    /// The Markdown submitted for each message sent or edited through the API.
    raw_contents: HashMap<u64, String>,
    rules: Vec<Rule>,
    pub requests: u64,
    /// While set, every request gets this fault and one-shot rules are left alone.
    pub blackout: Option<Fault>,
    /// While set, every `GET /events` without `dont_block=true` gets this fault.
    pub long_poll_fault: Option<Fault>,
    /// `(stream_id, lower-cased topic) -> policy`. Topic names match case-insensitively, as
    /// in Zulip; policy 0 is not stored.
    user_topics: BTreeMap<(u64, String), UserTopic>,
    channels: Channels,
    next_submessage_id: u64,
    /// When each user was last seen, with the `presence_last_update_id` of that report.
    presence: BTreeMap<u64, (zapi::UserPresenceDto, i64)>,
    /// The newest update ID in `presence`; 0 before the first report.
    presence_last_update_id: i64,
    pub presence_requests: Vec<PresenceRequest>,
    /// The users who set a status.
    user_statuses: BTreeMap<u64, zapi::UserStatusDto>,
    pub send_requests: Vec<SendRequest>,
    /// The status and body that `POST /messages` answered each `Idempotency-Key` with.
    idempotent_answers: HashMap<String, (u16, Vec<u8>)>,
    /// The filename and bytes of the mock user's profile picture, once they uploaded one.
    pub uploaded_avatar: Option<(String, Vec<u8>)>,
    /// Counts the changes of the mock user's profile picture. Its URL holds the number, so a new
    /// picture always has a new URL, as in Zulip.
    avatar_version: u64,
}

/// The parameters of a `POST /users/me/presence` request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresenceRequest {
    /// `"active"` or `"idle"`.
    pub status: String,
    pub ping_only: bool,
    pub new_user_input: bool,
    pub last_update_id: Option<i64>,
}

/// A `POST /messages` request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendRequest {
    pub content: String,
    pub queue_id: Option<String>,
    pub local_id: Option<String>,
    /// The `Idempotency-Key` header, whether or not the server's feature level honours it.
    pub idempotency_key: Option<String>,
}

/// What a `/public_emoji/` path answers with.
pub(crate) enum PublicEmoji {
    Bytes(Vec<u8>),
    /// HTTP 302 with this `Location`.
    Redirect(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reminder {
    pub message_id: u64,
    pub scheduled_delivery_timestamp: i64,
}

/// A request received under `/public_emoji/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicEmojiRequest {
    pub path: String,
    /// Whether the request carried an `Authorization` header. Its value is not kept.
    pub had_authorization: bool,
}

/// The Channels of the mock user, as `/register` lists them.
#[derive(Default)]
struct Channels {
    subscribed: Vec<Value>,
    left: Vec<Value>,
    never_subscribed: Vec<Value>,
    /// Whether a request or a helper changed the lists. Until then `/register` sends the ones it
    /// was configured with.
    changed: bool,
}

impl Channels {
    fn of_register(register: &Value) -> Self {
        let list = |key: &str| {
            let list = register.get(key).and_then(Value::as_array);
            list.cloned().unwrap_or_default()
        };
        Self {
            subscribed: list("subscriptions"),
            left: list("unsubscribed"),
            never_subscribed: list("never_subscribed"),
            changed: false,
        }
    }

    fn all(&self) -> impl Iterator<Item = &Value> {
        let others = self.left.iter().chain(&self.never_subscribed);
        self.subscribed.iter().chain(others)
    }

    /// Finds a Channel by name. Zulip ignores case here.
    fn by_name(&self, name: &str) -> Option<&Value> {
        let name = name.to_lowercase();
        self.all()
            .find(|c| channel_field(c, "name").to_lowercase() == name)
    }

    fn is_subscribed(&self, id: u64) -> bool {
        self.subscribed.iter().any(|c| channel_id(c) == id)
    }

    fn is_muted(&self, id: u64) -> bool {
        self.subscribed
            .iter()
            .any(|c| channel_id(c) == id && channel_flag(c, "is_muted"))
    }

    /// Changes one property of a Channel in whichever list has it.
    fn set(&mut self, id: u64, property: &str, value: Value) {
        self.changed = true;
        let others = self.left.iter_mut().chain(&mut self.never_subscribed);
        let channel = self.subscribed.iter_mut().chain(others);
        for channel in channel.filter(|c| channel_id(c) == id) {
            channel[property] = value.clone();
        }
    }

    /// Takes a Channel out of the lists.
    fn take(&mut self, id: u64) -> Option<Value> {
        self.changed = true;
        [
            &mut self.subscribed,
            &mut self.left,
            &mut self.never_subscribed,
        ]
        .into_iter()
        .find_map(|list| {
            let at = list.iter().position(|c| channel_id(c) == id)?;
            Some(list.remove(at))
        })
    }
}

fn channel_id(channel: &Value) -> u64 {
    channel
        .get("stream_id")
        .and_then(Value::as_u64)
        .unwrap_or(0)
}

fn channel_field<'a>(channel: &'a Value, key: &str) -> &'a str {
    channel.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn channel_flag(channel: &Value, key: &str) -> bool {
    channel.get(key).and_then(Value::as_bool) == Some(true)
}

struct UserTopic {
    /// The name as last set, which `/register` reports.
    name: String,
    policy: u8,
    last_updated: i64,
}

pub(crate) struct Shared {
    pub state: Mutex<State>,
    changed: watch::Sender<u64>,
    delays_ended: watch::Sender<u64>,
    shutdown: watch::Receiver<bool>,
}

impl State {
    pub fn new(mut config: MockConfig, realm_url: String) -> Self {
        let fixtures = std::mem::take(&mut config.fixtures);
        let mut messages = fixtures.messages.unwrap_or_else(fixtures::canned_messages);
        messages.sort_by_key(message_id);
        let next_message_id = messages.iter().map(message_id).max().unwrap_or(0) + 1;
        let next_submessage_id = messages.iter().map(max_submessage_id).max().unwrap_or(0) + 1;
        let uploads = fixtures
            .uploads
            .into_iter()
            .map(|(path, bytes)| (format!("/user_uploads/{path}"), bytes))
            .collect();
        let mut config = config;
        config.fixtures = crate::Fixtures {
            server_settings: fixtures.server_settings,
            register: fixtures.register,
            register_overrides: fixtures.register_overrides,
            ..crate::Fixtures::default()
        };
        let mut register =
            config.fixtures.register.clone().unwrap_or_else(|| {
                fixtures::canned_register(config.feature_level, &config.version)
            });
        config.fixtures.register_overrides.apply(&mut register);
        let channels = Channels::of_register(&register);
        Self {
            config,
            realm_url,
            messages,
            next_message_id: next_message_id.max(1000),
            seed_events: if fixtures.events.is_empty() {
                Vec::new()
            } else {
                fixtures.events
            },
            queues: BTreeMap::new(),
            next_queue: 1,
            uploads,
            public_emoji: HashMap::new(),
            public_emoji_requests: Vec::new(),
            reminders: Vec::new(),
            next_upload_id: 1,
            raw_contents: HashMap::new(),
            rules: Vec::new(),
            requests: 0,
            blackout: None,
            long_poll_fault: None,
            user_topics: BTreeMap::new(),
            channels,
            next_submessage_id,
            presence: BTreeMap::new(),
            presence_last_update_id: 0,
            presence_requests: Vec::new(),
            user_statuses: BTreeMap::new(),
            send_requests: Vec::new(),
            idempotent_answers: HashMap::new(),
            uploaded_avatar: None,
            avatar_version: 0,
        }
    }

    pub fn push_rule(
        &mut self,
        method: Option<&'static str>,
        path_prefix: Option<String>,
        narrow_operator: Option<&'static str>,
        fault: Fault,
    ) {
        self.rules.push(Rule {
            method,
            path_prefix,
            narrow_operator,
            send_only: false,
            fault,
        });
    }

    pub fn push_send_rule(&mut self, fault: Fault) {
        self.rules.push(Rule {
            method: None,
            path_prefix: None,
            narrow_operator: None,
            send_only: true,
            fault,
        });
    }

    pub fn clear_rules(&mut self) {
        self.rules.clear();
    }

    pub fn add_message(&mut self, message: Value) {
        self.next_message_id = self.next_message_id.max(message_id(&message) + 1);
        self.next_submessage_id = self.next_submessage_id.max(max_submessage_id(&message) + 1);
        self.messages.push(message);
        self.messages.sort_by_key(message_id);
    }

    pub fn enqueue(&mut self, queue_id: &str, events: Vec<Value>) -> Option<Vec<i64>> {
        let queue = self.queues.get_mut(queue_id)?;
        Some(events.into_iter().map(|event| queue.push(event)).collect())
    }

    pub fn broadcast(&mut self, event: &Value) {
        for queue in self.queues.values_mut().filter(|q| !q.expired) {
            queue.push(event.clone());
        }
    }

    pub fn set_presence(&mut self, user_id: u64, presence: zapi::UserPresenceDto) -> i64 {
        self.presence_last_update_id += 1;
        self.presence
            .insert(user_id, (presence, self.presence_last_update_id));
        self.presence_last_update_id
    }

    pub fn forget_presence(&mut self) {
        self.presence.clear();
        self.presence_last_update_id = 0;
    }

    pub fn add_channel(&mut self, id: u64, name: &str, description: &str, invite_only: bool) {
        let channel = json!({
            "stream_id": id,
            "name": name,
            "description": description,
            "invite_only": invite_only,
        });
        self.channels.take(id);
        self.channels.never_subscribed.push(channel.clone());
        self.broadcast(&json!({"type": "stream", "op": "create", "streams": [channel]}));
    }

    pub fn update_channel(&mut self, id: u64, name: &str, property: &str, value: Value) {
        self.channels.set(id, property, value.clone());
        self.broadcast(&json!({
            "type": "stream",
            "op": "update",
            "stream_id": id,
            "name": name,
            "property": property,
            "value": value,
        }));
    }

    pub fn delete_channel(&mut self, id: u64) {
        self.channels.take(id);
        self.broadcast(&json!({
            "type": "stream",
            "op": "delete",
            "streams": [{"stream_id": id}],
            "stream_ids": [id],
        }));
    }

    /// Subscribes the mock user and queues `subscription` with `op: "add"`. Returns false when
    /// they already were.
    fn subscribe(&mut self, id: u64) -> bool {
        if self.channels.is_subscribed(id) {
            return false;
        }
        let Some(mut channel) = self.channels.take(id) else {
            return false;
        };
        if let Some(obj) = channel.as_object_mut() {
            for (key, value) in [
                ("is_muted", json!(false)),
                ("pin_to_top", json!(false)),
                ("color", json!("#76ce90")),
            ] {
                obj.entry(key).or_insert(value);
            }
        }
        self.channels.subscribed.push(channel.clone());
        let event = json!({"type": "subscription", "op": "add", "subscriptions": [channel]});
        self.broadcast(&event);
        true
    }

    /// Unsubscribes the mock user and queues `subscription` with `op: "remove"`. Returns false
    /// when they were not subscribed.
    fn unsubscribe(&mut self, id: u64) -> bool {
        if !self.channels.is_subscribed(id) {
            return false;
        }
        let Some(channel) = self.channels.take(id) else {
            return false;
        };
        let event = json!({
            "type": "subscription",
            "op": "remove",
            "subscriptions": [{"stream_id": id, "name": channel_field(&channel, "name")}],
        });
        self.channels.left.push(channel);
        self.broadcast(&event);
        true
    }

    /// Mutes or unmutes a Channel and queues the two `subscription` events Zulip sends for that:
    /// `is_muted`, and `in_home_view` with the opposite value for older clients. Returns false
    /// when the mock user is not subscribed.
    fn set_channel_muted(&mut self, id: u64, muted: bool) -> bool {
        let mut subscribed = self.channels.subscribed.iter_mut();
        let Some(channel) = subscribed.find(|c| channel_id(c) == id) else {
            return false;
        };
        channel["is_muted"] = json!(muted);
        self.channels.changed = true;
        for (property, value) in [("is_muted", muted), ("in_home_view", !muted)] {
            self.broadcast(&json!({
                "type": "subscription",
                "op": "update",
                "stream_id": id,
                "property": property,
                "value": value,
            }));
        }
        true
    }

    /// Changes a Channel's color and broadcasts the `subscription` update event. Returns false
    /// when the mock user is not subscribed.
    fn set_channel_color(&mut self, id: u64, color: &str) -> bool {
        let mut subscribed = self.channels.subscribed.iter_mut();
        let Some(channel) = subscribed.find(|c| channel_id(c) == id) else {
            return false;
        };
        channel["color"] = json!(color);
        self.channels.changed = true;
        self.broadcast(&json!({
            "type": "subscription",
            "op": "update",
            "stream_id": id,
            "property": "color",
            "value": color,
        }));
        true
    }

    /// Adds the configured logo to a `POST /register` body.
    fn add_realm_icon(&self, register: &mut serde_json::Map<String, Value>) {
        for (key, value) in [
            ("realm_icon_url", &self.config.realm_icon_url),
            ("realm_icon_source", &self.config.realm_icon_source),
        ] {
            if let Some(value) = value {
                register.insert(key.to_owned(), json!(value));
            }
        }
    }

    /// Reports `realm_avatar_changes_disabled`, and the mock user's picture once a request changed
    /// it. A Gravatar image is `null` there, because clients that set `client_gravatar` compute it.
    fn add_avatar_state(&self, register: &mut serde_json::Map<String, Value>) {
        if self.config.realm_avatar_changes_disabled {
            register.insert("realm_avatar_changes_disabled".to_owned(), json!(true));
        }
        if self.avatar_version == 0 {
            return;
        }
        let url = self.uploaded_avatar.as_ref().map(|_| self.avatar_url());
        let users = register
            .get_mut("realm_users")
            .and_then(Value::as_array_mut);
        for user in users.into_iter().flatten() {
            if user.get("user_id").and_then(Value::as_u64) == Some(self.config.user_id) {
                user["avatar_url"] = json!(url);
            }
        }
    }

    /// The mock user's profile picture as Zulip names it in answers and events.
    fn avatar_url(&self) -> String {
        let version = self.avatar_version;
        match self.uploaded_avatar {
            Some(_) => format!("/user_avatars/2/mock-user-{version}.png"),
            None => {
                format!("https://secure.gravatar.com/avatar/mock?d=identicon&version={version}")
            }
        }
    }

    /// Changes the mock user's profile picture and queues `realm_user` for it. Returns its URL.
    fn change_avatar(&mut self, upload: Option<(String, Vec<u8>)>) -> String {
        self.avatar_version += 1;
        self.uploaded_avatar = upload;
        let url = self.avatar_url();
        if let Some((_, bytes)) = &self.uploaded_avatar {
            self.uploads.insert(url.clone(), bytes.clone());
        }
        let source = if self.uploaded_avatar.is_some() {
            "U"
        } else {
            "G"
        };
        self.broadcast(&json!({
            "type": "realm_user",
            "op": "update",
            "person": {
                "user_id": self.config.user_id,
                "avatar_source": source,
                "avatar_url": url,
                "avatar_url_medium": url,
                "avatar_version": self.avatar_version,
            },
        }));
        url
    }

    pub fn broadcast_presence(&mut self, user_id: u64, presence: zapi::UserPresenceDto) {
        let mut event = json!({"type": "presence"});
        if self.config.feature_level >= SIMPLIFIED_PRESENCE_EVENTS {
            event["presences"] = json!({ user_id.to_string(): presence });
        } else {
            let mut clients = serde_json::Map::new();
            for (client, status, timestamp) in [
                ("website", "active", presence.active_timestamp),
                ("ZulipMobile", "idle", presence.idle_timestamp),
            ] {
                if let Some(timestamp) = timestamp {
                    let report = json!({
                        "client": client,
                        "status": status,
                        "timestamp": timestamp,
                        "pushable": false,
                    });
                    clients.insert(client.to_owned(), report);
                }
            }
            event["user_id"] = json!(user_id);
            event["server_timestamp"] = json!(unix_now_f64());
            event["presence"] = Value::Object(clients);
        }
        self.broadcast(&event);
    }

    pub fn set_user_presence_enabled(&mut self, enabled: bool) {
        self.config.user_presence_enabled = enabled;
        self.broadcast(&json!({
            "type": "user_settings",
            "op": "update",
            "property": "presence_enabled",
            "value": enabled,
        }));
    }

    pub fn user_status(&self, user_id: u64) -> zapi::UserStatusDto {
        self.user_statuses
            .get(&user_id)
            .cloned()
            .unwrap_or_default()
    }

    /// Replaces the status of `user_id` and queues `user_status`.
    pub fn set_user_status(&mut self, user_id: u64, status: zapi::UserStatusDto) {
        let mut event = json!(status);
        event["type"] = json!("user_status");
        event["user_id"] = json!(user_id);
        if status == zapi::UserStatusDto::default() {
            self.user_statuses.remove(&user_id);
        } else {
            self.user_statuses.insert(user_id, status);
        }
        self.broadcast(&event);
    }

    /// `presences` reported after `last_update_id`, keyed by user ID.
    fn presences_since(&self, last_update_id: i64) -> Value {
        self.presence
            .iter()
            .filter(|(_, (_, update_id))| *update_id > last_update_id)
            .map(|(user_id, (presence, _))| (user_id.to_string(), json!(presence)))
            .collect::<serde_json::Map<_, _>>()
            .into()
    }

    /// Adds the presence settings to a `POST /register` body, and what was reported so far, if
    /// anything.
    fn add_presence(&self, register: &mut serde_json::Map<String, Value>) {
        let config = &self.config;
        for (key, set, default) in [
            (
                "server_presence_offline_threshold_seconds",
                config.server_presence_offline_threshold_seconds,
                200,
            ),
            (
                "server_presence_ping_interval_seconds",
                config.server_presence_ping_interval_seconds,
                60,
            ),
        ] {
            match set {
                Some(seconds) => {
                    register.insert(key.to_owned(), json!(seconds));
                }
                None => {
                    register.entry(key).or_insert(json!(default));
                }
            }
        }
        if config.realm_presence_disabled {
            register.insert("realm_presence_disabled".to_owned(), json!(true));
        } else {
            register
                .entry("realm_presence_disabled")
                .or_insert(json!(false));
        }
        let settings = register.entry("user_settings").or_insert_with(|| json!({}));
        if let Some(settings) = settings.as_object_mut() {
            settings.insert(
                "presence_enabled".to_owned(),
                json!(config.user_presence_enabled),
            );
        }
        if !self.user_statuses.is_empty() {
            register.insert("user_status".to_owned(), json!(self.user_statuses));
        }
        if !self.presence.is_empty() {
            register.insert("presences".to_owned(), self.presences_since(-1));
            register.insert(
                "presence_last_update_id".to_owned(),
                json!(self.presence_last_update_id),
            );
            register.insert("server_timestamp".to_owned(), json!(unix_now_f64()));
        }
    }

    /// Queues `restart` on every live queue, naming the server's current version.
    pub fn restart(&mut self) {
        let event = json!({
            "type": "restart",
            "zulip_version": self.config.version,
            "zulip_merge_base": self.config.version,
            "zulip_feature_level": self.config.feature_level,
            "server_generation": unix_now(),
        });
        self.broadcast(&event);
    }

    /// The fault every request like this one gets at the moment, if any.
    fn standing_fault(&self, req: &Request) -> Option<Fault> {
        let long_poll = || req.method == "GET" && req.path == EVENTS_PATH && !dont_block(req);
        self.blackout
            .clone()
            .or_else(|| self.long_poll_fault.clone().filter(|_| long_poll()))
    }

    /// Removes and returns the first rule that applies to this request. `OutOfOrderEvents` is
    /// left for the events handler, which knows when a response actually carries events.
    fn take_fault(&mut self, req: &Request) -> Option<Fault> {
        let (method, path) = (req.method.as_str(), req.path.as_str());
        let pos = self.rules.iter().position(|rule| {
            let path_ok = rule
                .path_prefix
                .as_deref()
                .is_none_or(|prefix| path.starts_with(prefix));
            let kind_ok = match rule.fault {
                Fault::OutOfOrderEvents => false,
                Fault::BadEventQueueId => method == "GET" && path == EVENTS_PATH,
                _ => true,
            };
            let narrow_ok = rule
                .narrow_operator
                .is_none_or(|op| has_narrow_operator(req, op));
            let send_ok = !rule.send_only || (method == "POST" && path == "/api/v1/messages");
            path_ok && kind_ok && narrow_ok && send_ok && rule.method.is_none_or(|m| m == method)
        })?;
        Some(self.rules.remove(pos).fault)
    }

    fn take_reorder(&mut self) -> bool {
        match self
            .rules
            .iter()
            .position(|r| r.fault == Fault::OutOfOrderEvents)
        {
            Some(pos) => {
                self.rules.remove(pos);
                true
            }
            None => false,
        }
    }

    pub fn sent_contents(&self) -> Vec<String> {
        let me = Some(self.config.user_id);
        self.messages
            .iter()
            .filter(|m| m.get("sender_id").and_then(Value::as_u64) == me)
            .filter_map(|m| self.raw_contents.get(&message_id(m)).cloned())
            .collect()
    }

    pub fn pending_faults(&self) -> usize {
        self.rules.len()
    }

    pub fn expire_all(&mut self) {
        for queue in self.queues.values_mut() {
            queue.expired = true;
        }
    }

    /// The Markdown of `message`, or the text of its paragraph when none was submitted.
    fn raw_content(&self, message: &Value) -> String {
        let submitted = self.raw_contents.get(&message_id(message));
        submitted.cloned().unwrap_or_else(|| {
            let html = message
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or_default();
            html.strip_prefix("<p>")
                .and_then(|h| h.strip_suffix("</p>"))
                .unwrap_or(html)
                .to_owned()
        })
    }

    fn message_mut(&mut self, id: u64) -> Option<&mut Value> {
        self.messages.iter_mut().find(|m| message_id(m) == id)
    }

    /// The `display_recipient` of a Channel, taken from any stored message in it, else from the
    /// Channel lists.
    fn channel_name(&self, stream_id: u64) -> String {
        self.messages
            .iter()
            .find(|m| {
                !is_direct(m) && m.get("stream_id").and_then(Value::as_u64) == Some(stream_id)
            })
            .and_then(|m| m.get("display_recipient").and_then(Value::as_str))
            .or_else(|| {
                let channel = self.channels.all().find(|c| channel_id(c) == stream_id)?;
                channel.get("name")?.as_str()
            })
            .map_or_else(|| format!("channel-{stream_id}"), str::to_owned)
    }

    fn take_message_id(&mut self) -> u64 {
        let id = self.next_message_id;
        self.next_message_id += 1;
        id
    }

    /// Stores `message` and queues a `message` event carrying `flags` on every live queue.
    fn store_and_broadcast(&mut self, message: Value, flags: &[String]) {
        let event = json!({"type": "message", "message": message, "flags": flags});
        self.messages.push(message);
        self.messages.sort_by_key(message_id);
        self.broadcast(&event);
    }

    pub fn post_channel(&mut self, post: Post<'_>, channel_id: u64, topic: &str) -> u64 {
        let id = self.take_message_id();
        let name = self.channel_name(channel_id);
        let mut message = fixtures::channel_message(id, channel_id, &name, topic, "");
        post.apply(&mut message);
        self.store_and_broadcast(message, &post.flags);
        id
    }

    /// The mock user is added to the participants when `recipients` leaves them out, since
    /// the mock only models that user's view.
    pub fn post_direct(&mut self, post: Post<'_>, recipients: &[u64]) -> u64 {
        let id = self.take_message_id();
        let mut users: Vec<u64> = recipients.to_vec();
        users.push(post.sender_id);
        users.push(self.config.user_id);
        users.sort_unstable();
        users.dedup();
        let mut message = fixtures::direct_message(id, post.sender_id, &users, "");
        post.apply(&mut message);
        self.store_and_broadcast(message, &post.flags);
        id
    }

    /// Replaces a message's rendered HTML and queues `update_message`. With
    /// `edit_timestamp` set this is a content edit; without it, a rendering-only update that
    /// leaves `last_edit_timestamp` alone. Returns false when the message does not exist.
    pub fn edit_content(&mut self, id: u64, html: &str, edit_timestamp: Option<i64>) -> bool {
        let me = self.config.user_id;
        if edit_timestamp.is_some() {
            self.raw_contents.remove(&id);
        }
        let Some(message) = self.message_mut(id) else {
            return false;
        };
        message["content"] = json!(html);
        if let Some(ts) = edit_timestamp {
            message["last_edit_timestamp"] = json!(ts);
        }
        let mut event = json!({
            "type": "update_message",
            "user_id": me,
            "message_id": id,
            "message_ids": [id],
            "rendered_content": html,
            "rendering_only": edit_timestamp.is_none(),
            "flags": message.get("flags").cloned().unwrap_or_else(|| json!([])),
        });
        if let Some(stream_id) = channel_of(message) {
            event["stream_id"] = json!(stream_id);
        }
        if let Some(ts) = edit_timestamp {
            event["edit_timestamp"] = json!(ts);
        }
        self.broadcast(&event);
        true
    }

    pub fn delete_message(&mut self, id: u64) -> bool {
        let Some(pos) = self.messages.iter().position(|m| message_id(m) == id) else {
            return false;
        };
        let message = self.messages.remove(pos);
        self.raw_contents.remove(&id);
        let mut event = json!({
            "type": "delete_message",
            "message_ids": [id],
            "message_type": message.get("type").cloned().unwrap_or_else(|| json!("stream")),
        });
        if let Some(stream_id) = channel_of(&message) {
            event["stream_id"] = json!(stream_id);
            event["topic"] = message.get("subject").cloned().unwrap_or_else(|| json!(""));
        }
        self.broadcast(&event);
        true
    }

    /// Adds or removes one user's reaction. Returns `None` when the message does not exist
    /// and `Some(changed)` otherwise; the `reaction` event is queued only on a change, so
    /// repeating a request is harmless.
    pub fn set_reaction(&mut self, id: u64, add: bool, reaction: &Reaction) -> Option<bool> {
        let message = self.message_mut(id)?;
        if !message.get("reactions").is_some_and(Value::is_array) {
            message["reactions"] = json!([]);
        }
        let list = message.get_mut("reactions").and_then(Value::as_array_mut)?;
        let same = |r: &Value| {
            r.get("user_id").and_then(Value::as_u64) == Some(reaction.user_id)
                && r.get("emoji_code").and_then(Value::as_str) == Some(reaction.emoji_code.as_str())
                && r.get("reaction_type").and_then(Value::as_str)
                    == Some(reaction.reaction_type.as_str())
        };
        let present = list.iter().any(same);
        let changed = if add && !present {
            list.push(json!({
                "emoji_name": reaction.emoji_name,
                "emoji_code": reaction.emoji_code,
                "reaction_type": reaction.reaction_type,
                "user_id": reaction.user_id,
            }));
            true
        } else if !add && present {
            list.retain(|r| !same(r));
            true
        } else {
            false
        };
        if changed {
            let event = json!({
                "type": "reaction",
                "op": if add { "add" } else { "remove" },
                "message_id": id,
                "user_id": reaction.user_id,
                "emoji_name": reaction.emoji_name,
                "emoji_code": reaction.emoji_code,
                "reaction_type": reaction.reaction_type,
            });
            self.broadcast(&event);
        }
        Some(changed)
    }

    /// Queues a `typing` event. `target` holds `message_type` and either `stream_id` and
    /// `topic` or `recipients`.
    pub fn typing(&mut self, sender_id: u64, start: bool, target: Value) {
        let email = if sender_id == self.config.user_id {
            self.config.username.clone()
        } else {
            String::new()
        };
        let mut event = json!({
            "type": "typing",
            "op": if start { "start" } else { "stop" },
            "sender": {"user_id": sender_id, "email": email},
        });
        if let (Some(obj), Value::Object(extra)) = (event.as_object_mut(), target) {
            obj.extend(extra);
        }
        self.broadcast(&event);
    }

    pub fn set_user_topic(&mut self, stream_id: u64, topic: &str, policy: u8) {
        let now = unix_now();
        let key = (stream_id, topic.to_lowercase());
        if policy == 0 {
            self.user_topics.remove(&key);
        } else {
            let entry = UserTopic {
                name: topic.to_owned(),
                policy,
                last_updated: now,
            };
            self.user_topics.insert(key, entry);
        }
        let event = json!({
            "type": "user_topic",
            "stream_id": stream_id,
            "topic_name": topic,
            "last_updated": now,
            "visibility_policy": policy,
        });
        self.broadcast(&event);
    }

    pub fn append_submessage(
        &mut self,
        id: u64,
        sender_id: u64,
        msg_type: &str,
        content: &str,
    ) -> Option<u64> {
        let submessage_id = self.next_submessage_id;
        let message = self.message_mut(id)?;
        if !message.get("submessages").is_some_and(Value::is_array) {
            message["submessages"] = json!([]);
        }
        message
            .get_mut("submessages")
            .and_then(Value::as_array_mut)?
            .push(json!({
                "id": submessage_id,
                "message_id": id,
                "sender_id": sender_id,
                "msg_type": msg_type,
                "content": content,
            }));
        self.next_submessage_id += 1;
        let event = json!({
            "type": "submessage",
            "message_id": id,
            "sender_id": sender_id,
            "submessage_id": submessage_id,
            "msg_type": msg_type,
            "content": content,
        });
        self.broadcast(&event);
        Some(submessage_id)
    }

    /// Adds or removes `flag` on the listed messages and queues `update_message_flags`.
    /// Returns the ids that exist.
    pub fn apply_flags(&mut self, ids: &[u64], add: bool, flag: &str) -> Vec<u64> {
        let mut changed = Vec::new();
        for message in self.messages.iter_mut() {
            if !ids.contains(&message_id(message)) {
                continue;
            }
            if !message.get("flags").is_some_and(Value::is_array) {
                message["flags"] = json!([]);
            }
            let Some(flags) = message.get_mut("flags").and_then(Value::as_array_mut) else {
                continue;
            };
            let present = flags.iter().any(|f| f.as_str() == Some(flag));
            if add && !present {
                flags.push(json!(flag));
            } else if !add && present {
                flags.retain(|f| f.as_str() != Some(flag));
            }
            changed.push(message_id(message));
        }
        let event = json!({
            "type": "update_message_flags",
            "op": if add { "add" } else { "remove" },
            "flag": flag,
            "messages": changed,
            "all": false,
        });
        self.broadcast(&event);
        changed
    }

    /// Ascending ids of the messages carrying the `starred` flag.
    fn starred_ids(&self) -> Value {
        let mut ids: Vec<u64> = self
            .messages
            .iter()
            .filter(|m| has_flag(m, "starred"))
            .map(message_id)
            .collect();
        ids.sort_unstable();
        json!(ids)
    }

    /// Whether this Topic counts as muted by Zulip's rules (docs/ground-truth.md section 2.6): the
    /// mock user muted it (1), or muted its Channel and did not unmute (2) or follow (3) the Topic.
    fn topic_muted(&self, stream_id: u64, topic: &str) -> bool {
        let policy = self.user_topics.get(&(stream_id, topic.to_lowercase()));
        match policy.map(|t| t.policy) {
            Some(1) => true,
            Some(2 | 3) => false,
            _ => self.channels.is_muted(stream_id),
        }
    }

    /// `unread_msgs` built from the stored messages: every message without the `read` flag.
    /// Messages in muted Topics are listed under `streams` but left out of `count`, and their
    /// wildcard mentions are not listed under `mentions`.
    fn unread_msgs(&self) -> Value {
        let me = self.config.user_id;
        let mut streams: Vec<(u64, String, Vec<u64>)> = Vec::new();
        let mut pms: Vec<(u64, Vec<u64>)> = Vec::new();
        let mut huddles: Vec<(String, Vec<u64>)> = Vec::new();
        let mut mentions = Vec::new();
        let mut count = 0u64;
        for m in self.messages.iter().filter(|m| !has_flag(m, "read")) {
            let id = message_id(m);
            let muted = channel_of(m).is_some_and(|stream_id| {
                let topic = m.get("subject").and_then(Value::as_str).unwrap_or_default();
                self.topic_muted(stream_id, topic)
            });
            if !muted {
                count += 1;
            }
            let wildcard = [
                "stream_wildcard_mentioned",
                "topic_wildcard_mentioned",
                "wildcard_mentioned",
            ]
            .iter()
            .any(|f| has_flag(m, f));
            if has_flag(m, "mentioned") || (wildcard && !muted) {
                mentions.push(id);
            }
            if is_direct(m) {
                let mut users = participants(m);
                users.push(me);
                users.sort_unstable();
                users.dedup();
                let others: Vec<u64> = users.iter().copied().filter(|u| *u != me).collect();
                if others.len() <= 1 {
                    let other = others.first().copied().unwrap_or(me);
                    match pms.iter_mut().find(|(o, _)| *o == other) {
                        Some((_, ids)) => ids.push(id),
                        None => pms.push((other, vec![id])),
                    }
                } else {
                    let key = users
                        .iter()
                        .map(u64::to_string)
                        .collect::<Vec<_>>()
                        .join(",");
                    match huddles.iter_mut().find(|(k, _)| *k == key) {
                        Some((_, ids)) => ids.push(id),
                        None => huddles.push((key, vec![id])),
                    }
                }
            } else {
                let stream_id = m.get("stream_id").and_then(Value::as_u64).unwrap_or(0);
                let topic = m
                    .get("subject")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                // Zulip groups Topics case-insensitively; the first spelling seen is kept.
                let folded = topic.to_lowercase();
                match streams
                    .iter_mut()
                    .find(|(s, t, _)| *s == stream_id && t.to_lowercase() == folded)
                {
                    Some((_, _, ids)) => ids.push(id),
                    None => streams.push((stream_id, topic, vec![id])),
                }
            }
        }
        json!({
            "count": count,
            "pms": pms
                .into_iter()
                .map(|(other, ids)| json!({"other_user_id": other, "unread_message_ids": ids}))
                .collect::<Vec<_>>(),
            "streams": streams
                .into_iter()
                .map(|(stream_id, topic, ids)| {
                    json!({"stream_id": stream_id, "topic": topic, "unread_message_ids": ids})
                })
                .collect::<Vec<_>>(),
            "huddles": huddles
                .into_iter()
                .map(|(key, ids)| json!({"user_ids_string": key, "unread_message_ids": ids}))
                .collect::<Vec<_>>(),
            "mentions": mentions,
            "old_unreads_missing": false,
        })
    }

    fn user_topics_json(&self) -> Value {
        Value::Array(
            self.user_topics
                .iter()
                .map(|((stream_id, _), topic)| {
                    json!({
                        "stream_id": stream_id,
                        "topic_name": topic.name,
                        "last_updated": topic.last_updated,
                        "visibility_policy": topic.policy,
                    })
                })
                .collect(),
        )
    }
}

/// Sender and body of a message posted by a helper; the HTML is stored as given.
pub(crate) struct Post<'a> {
    pub sender_id: u64,
    pub sender_name: &'a str,
    pub html: &'a str,
    pub flags: Vec<String>,
}

impl Post<'_> {
    fn apply(&self, message: &mut Value) {
        message["sender_id"] = json!(self.sender_id);
        message["sender_full_name"] = json!(self.sender_name);
        message["content"] = json!(self.html);
        message["flags"] = json!(self.flags);
    }
}

pub(crate) struct Reaction {
    pub user_id: u64,
    pub emoji_name: String,
    pub emoji_code: String,
    pub reaction_type: String,
}

impl Queue {
    fn new() -> Self {
        Self {
            events: Vec::new(),
            next_id: 0,
            expired: false,
        }
    }

    fn push(&mut self, mut event: Value) -> i64 {
        let id = self.next_id;
        self.next_id += 1;
        if let Some(obj) = event.as_object_mut() {
            obj.insert("id".to_owned(), json!(id));
        }
        self.events.push(event);
        id
    }
}

const EVENTS_PATH: &str = "/api/v1/events";
const AVATAR_PATH: &str = "/api/v1/users/me/avatar";
/// Zulip's default `MAX_AVATAR_FILE_SIZE_MIB`, in bytes.
const MAX_AVATAR_BYTES: usize = 5 * 1024 * 1024;

fn message_id(message: &Value) -> u64 {
    message.get("id").and_then(Value::as_u64).unwrap_or(0)
}

/// The answer for a fault that ends the request at once. `Delay` is handled by the caller.
/// `OutOfOrderEvents` only reaches here during a blackout, where it means HTTP 503.
fn fault_outcome(fault: &Fault, req: &Request) -> Outcome {
    match fault {
        Fault::DropConnection | Fault::LoseAnswer => Outcome::Drop,
        Fault::Status(status) | Fault::HeldStatus(status) => {
            Outcome::Respond(error_json(*status, "MOCK_FAULT", "injected fault"))
        }
        Fault::BadRequest => Outcome::Respond(error_json(400, "BAD_REQUEST", "injected refusal")),
        Fault::GatewayStatus(status) => Outcome::Respond(Response::html(*status)),
        Fault::Redirect { location } => {
            let mut resp = Response::html(302);
            resp.headers.push(("Location", location.clone()));
            Outcome::Respond(resp)
        }
        Fault::RateLimit { retry_after_secs } => {
            let mut resp = Response::json(
                429,
                &json!({
                    "result": "error",
                    "code": "RATE_LIMIT_HIT",
                    "msg": "API usage exceeded rate limit",
                    "retry-after": retry_after_secs,
                }),
            );
            resp.headers
                .push(("Retry-After", retry_after_secs.to_string()));
            Outcome::Respond(resp)
        }
        Fault::BadEventQueueId => {
            let queue_id = req.param("queue_id").unwrap_or_default();
            Outcome::Respond(bad_queue(&queue_id))
        }
        Fault::OutOfOrderEvents | Fault::Delay(_) => {
            Outcome::Respond(error_json(503, "MOCK_FAULT", "injected fault"))
        }
    }
}

fn is_direct(message: &Value) -> bool {
    message.get("type").and_then(Value::as_str) == Some("private")
}

/// The Channel id of a channel message, `None` for a Direct Message.
fn channel_of(message: &Value) -> Option<u64> {
    if is_direct(message) {
        return None;
    }
    message.get("stream_id").and_then(Value::as_u64)
}

/// User ids in a Direct Message's `display_recipient`.
fn participants(message: &Value) -> Vec<u64> {
    message
        .get("display_recipient")
        .and_then(Value::as_array)
        .map(|people| {
            people
                .iter()
                .filter_map(|p| p.get("id").and_then(Value::as_u64))
                .collect()
        })
        .unwrap_or_default()
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// The form of `server_timestamp` in presence data.
fn unix_now_f64() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// Whether `text` is a hyphenated UUID, the form Zulip requires of an `Idempotency-Key`.
fn is_uuid(text: &str) -> bool {
    text.len() == 36
        && text.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

fn error_json(status: u16, code: &str, msg: &str) -> Response {
    Response::json(
        status,
        &json!({"result": "error", "msg": msg, "code": code}),
    )
}

fn ok_json(mut body: Value) -> Response {
    if let Some(obj) = body.as_object_mut() {
        obj.entry("result").or_insert(json!("success"));
        obj.entry("msg").or_insert(json!(""));
    }
    Response::json(200, &body)
}

fn bad_queue(queue_id: &str) -> Response {
    Response::json(
        400,
        &json!({
            "result": "error",
            "code": "BAD_EVENT_QUEUE_ID",
            "msg": format!("Bad event queue ID: {queue_id}"),
            "queue_id": queue_id,
        }),
    )
}

/// A request parameter that holds a JSON array.
fn json_list(req: &Request, name: &str) -> Option<Vec<Value>> {
    serde_json::from_str(&req.param(name)?).ok()
}

/// Whether a `GET /events` asks to be answered at once.
fn dont_block(req: &Request) -> bool {
    req.param("dont_block").as_deref() == Some("true")
}

impl Shared {
    pub fn new(state: State, shutdown: watch::Receiver<bool>) -> Self {
        let (changed, _) = watch::channel(0);
        let (delays_ended, _) = watch::channel(0);
        Self {
            state: Mutex::new(state),
            changed,
            delays_ended,
            shutdown,
        }
    }

    pub fn end_running_delays(&self) {
        self.delays_ended.send_modify(|ended| *ended += 1);
    }

    pub fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Wakes long-polling `GET /events` requests.
    pub fn notify(&self) {
        self.changed.send_modify(|v| *v += 1);
    }

    pub async fn handle(&self, req: &Request) -> Outcome {
        let mut delays_ended = self.delays_ended.subscribe();
        let fault = {
            let mut st = self.lock();
            st.requests += 1;
            match st.standing_fault(req) {
                Some(fault) => Some(fault),
                None => st.take_fault(req),
            }
        };
        match fault {
            Some(Fault::Delay(delay)) => {
                let mut shutdown = self.shutdown.clone();
                tokio::select! {
                    () = tokio::time::sleep(delay) => {}
                    _ = delays_ended.changed() => {}
                    _ = shutdown.changed() => return Outcome::Drop,
                }
            }
            Some(fault @ Fault::HeldStatus(_)) => {
                let mut shutdown = self.shutdown.clone();
                return tokio::select! {
                    _ = delays_ended.changed() => fault_outcome(&fault, req),
                    _ = shutdown.changed() => Outcome::Drop,
                };
            }
            Some(Fault::LoseAnswer) => {
                self.route(req).await;
                return Outcome::Drop;
            }
            Some(fault) => return fault_outcome(&fault, req),
            None => {}
        }
        self.route(req).await
    }

    async fn route(&self, req: &Request) -> Outcome {
        let path = req.path.as_str();
        let method = req.method.as_str();
        let resp = match (method, path) {
            ("GET", "/api/v1/server_settings") => self.server_settings(),
            ("POST", "/api/v1/fetch_api_key") => self.fetch_api_key(req),
            ("GET", EVENTS_PATH) => return self.get_events(req).await,
            (_, p) if p.starts_with("/user_uploads/") || p.starts_with("/user_avatars/") => {
                if method == "GET" {
                    self.download(req)
                } else {
                    error_json(405, "BAD_REQUEST", "Method not allowed")
                }
            }
            ("GET", p) if p.starts_with("/public_emoji/") => self.public_emoji(req),
            _ if path.starts_with(API) => {
                if !self.is_authorized(req) {
                    return Outcome::Respond(unauthorized());
                }
                if let Some((id, rest)) = message_route(path) {
                    return Outcome::Respond(match (method, rest) {
                        ("GET", "") => self.get_message(id),
                        ("PATCH", "") => self.update_message(req, id),
                        ("DELETE", "") => self.delete_message(id),
                        ("POST", "reactions") => self.reaction(req, id, true),
                        ("DELETE", "reactions") => self.reaction(req, id, false),
                        _ => error_json(404, "BAD_REQUEST", "Unknown endpoint"),
                    });
                }
                match (method, path) {
                    ("POST", "/api/v1/register") => self.register(),
                    ("DELETE", EVENTS_PATH) => self.delete_queue(req),
                    ("GET", "/api/v1/messages") => self.get_messages(req),
                    ("POST", "/api/v1/messages") => self.send_message(req),
                    ("POST", "/api/v1/user_uploads") => self.upload_file(req),
                    ("POST", AVATAR_PATH) => self.upload_avatar(req),
                    ("DELETE", AVATAR_PATH) => self.delete_avatar(),
                    ("POST", "/api/v1/messages/flags") => self.update_flags(req),
                    ("POST", "/api/v1/messages/flags/narrow") => self.update_flags_for_narrow(req),
                    ("POST", "/api/v1/typing") => self.typing(req),
                    ("POST", "/api/v1/users/me/presence") => self.update_presence(req),
                    ("PATCH", "/api/v1/settings") => self.update_settings(req),
                    ("POST", "/api/v1/users/me/status") => self.update_status(req),
                    ("POST", "/api/v1/user_topics") => self.user_topic(req),
                    ("POST", "/api/v1/users/me/subscriptions") => self.subscribe(req),
                    ("DELETE", "/api/v1/users/me/subscriptions") => self.unsubscribe(req),
                    ("POST", "/api/v1/users/me/subscriptions/properties") => {
                        self.subscription_properties(req)
                    }
                    ("POST", "/api/v1/submessage") => self.submessage(req),
                    ("POST", "/api/v1/reminders") => self.create_reminder(req),
                    ("GET", "/api/v1/reminders") => self.list_reminders(),
                    ("GET", p) if topics_stream_id(p).is_some() => {
                        self.channel_topics(req, topics_stream_id(p).unwrap_or_default())
                    }
                    _ => error_json(404, "BAD_REQUEST", "Unknown endpoint"),
                }
            }
            _ => error_json(404, "BAD_REQUEST", "Not found"),
        };
        Outcome::Respond(resp)
    }

    fn is_authorized(&self, req: &Request) -> bool {
        let st = self.lock();
        req.basic_auth()
            .is_some_and(|(user, key)| user == st.config.username && key == st.config.api_key)
    }

    fn server_settings(&self) -> Response {
        let st = self.lock();
        let mut body = st
            .config
            .fixtures
            .server_settings
            .clone()
            .unwrap_or_else(|| {
                fixtures::canned_server_settings(
                    st.config.feature_level,
                    &st.config.version,
                    &st.realm_url,
                )
            });
        if let Some(obj) = body.as_object_mut() {
            obj.insert(
                "zulip_feature_level".to_owned(),
                json!(st.config.feature_level),
            );
            obj.insert("zulip_version".to_owned(), json!(st.config.version));
            obj.insert("realm_url".to_owned(), json!(st.realm_url));
            if let Some(icon) = &st.config.realm_icon_url {
                obj.insert("realm_icon".to_owned(), json!(icon));
            }
        }
        apply_auth_methods(&mut body, &st.config.external_authentication_methods);
        ok_json(body)
    }

    fn fetch_api_key(&self, req: &Request) -> Response {
        let st = self.lock();
        let user = req.param("username");
        let pass = req.param("password");
        if user.as_deref() == Some(st.config.username.as_str())
            && pass.as_deref() == Some(st.config.password.as_str())
        {
            ok_json(json!({
                "api_key": st.config.api_key,
                "email": st.config.username,
                "user_id": st.config.user_id,
            }))
        } else {
            error_json(
                401,
                "AUTHENTICATION_FAILED",
                "Your username or password is incorrect.",
            )
        }
    }

    fn register(&self) -> Response {
        let mut st = self.lock();
        // A fixture register body is replayed as recorded. Without one, unread state and
        // Topic visibility come from the current server state, so re-registering after a
        // queue expiry sees edits, deletions, and flag changes made in the meantime.
        let mut body = match st.config.fixtures.register.clone() {
            Some(body) => body,
            None => {
                let mut body =
                    fixtures::canned_register(st.config.feature_level, &st.config.version);
                body["unread_msgs"] = st.unread_msgs();
                body["user_topics"] = st.user_topics_json();
                body["starred_messages"] = st.starred_ids();
                body
            }
        };
        st.config.fixtures.register_overrides.apply(&mut body);
        if st.channels.changed {
            body["subscriptions"] = json!(st.channels.subscribed);
            body["unsubscribed"] = json!(st.channels.left);
            body["never_subscribed"] = json!(st.channels.never_subscribed);
        }
        let queue_id = format!("mock-queue-{}", st.next_queue);
        st.next_queue += 1;
        let last_event_id = body
            .get("last_event_id")
            .and_then(Value::as_i64)
            .unwrap_or(-1);
        let mut queue = Queue::new();
        queue.next_id = last_event_id + 1;
        for event in st.seed_events.clone() {
            queue.push(event);
        }
        st.queues.insert(queue_id.clone(), queue);
        let feature_level = st.config.feature_level;
        let version = st.config.version.clone();
        let user_id = st.config.user_id;
        if let Some(obj) = body.as_object_mut() {
            st.add_presence(obj);
            st.add_realm_icon(obj);
            st.add_avatar_state(obj);
        }
        drop(st);
        if let Some(obj) = body.as_object_mut() {
            obj.insert("queue_id".to_owned(), json!(queue_id));
            obj.insert("last_event_id".to_owned(), json!(last_event_id));
            obj.insert("zulip_feature_level".to_owned(), json!(feature_level));
            obj.insert("zulip_version".to_owned(), json!(version));
            obj.entry("user_id").or_insert(json!(user_id));
            obj.entry("event_queue_longpoll_timeout_seconds")
                .or_insert(json!(90));
        }
        ok_json(body)
    }

    /// `PATCH /settings`, for `presence_enabled` only.
    fn update_settings(&self, req: &Request) -> Response {
        let enabled = match req.param("presence_enabled").as_deref() {
            Some("true") => true,
            Some("false") => false,
            _ => {
                let msg = "Missing or invalid 'presence_enabled'";
                return error_json(400, "BAD_REQUEST", msg);
            }
        };
        self.lock().set_user_presence_enabled(enabled);
        self.notify();
        ok_json(json!({}))
    }

    /// `POST /users/me/status`. As on Zulip, a parameter that is not sent keeps its value, and an
    /// empty `emoji_name` clears the emoji.
    fn update_status(&self, req: &Request) -> Response {
        let (text, emoji_name) = (req.param("status_text"), req.param("emoji_name"));
        if text.is_none() && emoji_name.is_none() {
            return error_json(400, "BAD_REQUEST", "Client did not pass any new values.");
        }
        let text = text.map(|t| t.trim().to_owned());
        if (text.as_ref()).is_some_and(|t| t.chars().count() > zapi::MAX_STATUS_TEXT_CHARS) {
            let msg = "status_text is too long (limit: 60 characters)";
            return error_json(400, "BAD_REQUEST", msg);
        }
        let mut st = self.lock();
        let me = st.config.user_id;
        let mut status = st.user_status(me);
        if let Some(text) = text {
            status.status_text = text;
        }
        if let Some(name) = emoji_name {
            let detail = |key: &str| {
                let sent = req.param(key).filter(|_| !name.is_empty());
                sent.unwrap_or_default()
            };
            status.emoji_code = detail("emoji_code");
            status.reaction_type = detail("reaction_type");
            if !name.is_empty() && status.emoji_code.is_empty() {
                return error_json(400, "BAD_REQUEST", "Invalid emoji code.");
            }
            status.emoji_name = name;
        }
        st.set_user_status(me, status);
        drop(st);
        self.notify();
        ok_json(json!({}))
    }

    /// `POST /users/me/presence`: records the mock user's status, unless they are invisible, and
    /// returns the presences reported after `last_update_id`, their own included. Queues no event.
    fn update_presence(&self, req: &Request) -> Response {
        let flag = |name: &str| req.param(name).as_deref() == Some("true");
        let status = req.param("status").unwrap_or_default();
        let active = match status.as_str() {
            "active" => true,
            "idle" => false,
            _ => return error_json(400, "BAD_REQUEST", "Invalid status"),
        };
        let last_update_id = match req.param("last_update_id").map(|v| v.parse::<i64>()) {
            None => None,
            Some(Ok(id)) if id >= -1 => Some(id),
            Some(_) => return error_json(400, "BAD_REQUEST", "Invalid last_update_id"),
        };
        let ping_only = flag("ping_only");
        let mut st = self.lock();
        st.presence_requests.push(PresenceRequest {
            status,
            ping_only,
            new_user_input: flag("new_user_input"),
            last_update_id,
        });
        let me = st.config.user_id;
        let now = Some(unix_now());
        let mut presence = st.presence.get(&me).map(|(p, _)| *p).unwrap_or_default();
        presence.idle_timestamp = now;
        if active {
            presence.active_timestamp = now;
        }
        if st.config.user_presence_enabled {
            st.set_presence(me, presence);
        }
        if ping_only {
            return ok_json(json!({}));
        }
        ok_json(json!({
            "presences": st.presences_since(last_update_id.unwrap_or(-1)),
            "presence_last_update_id": st.presence_last_update_id,
            "server_timestamp": unix_now_f64(),
        }))
    }

    async fn get_events(&self, req: &Request) -> Outcome {
        if !self.is_authorized(req) {
            return Outcome::Respond(unauthorized());
        }
        let Some(queue_id) = req.param("queue_id") else {
            return Outcome::Respond(error_json(
                400,
                "REQUEST_VARIABLE_MISSING",
                "Missing 'queue_id' argument",
            ));
        };
        let last_event_id: i64 = req
            .param("last_event_id")
            .and_then(|v| v.parse().ok())
            .unwrap_or(-1);
        let dont_block = dont_block(req);
        let mut changes = self.changed.subscribe();
        let mut shutdown = self.shutdown.clone();
        let deadline = Instant::now() + self.lock().config.poll_wait;
        loop {
            {
                let mut st = self.lock();
                // A standing fault that starts while this poll waits ends it the same way.
                if let Some(fault) = st.standing_fault(req)
                    && !matches!(fault, Fault::Delay(_))
                {
                    return fault_outcome(&fault, req);
                }
                let pending = match st.queues.get_mut(&queue_id) {
                    Some(queue) if !queue.expired => {
                        queue.events.retain(|e| event_id(e) > last_event_id);
                        queue.events.clone()
                    }
                    _ => return Outcome::Respond(bad_queue(&queue_id)),
                };
                if !pending.is_empty() {
                    let mut events = pending;
                    // A Delay blackout serves polls normally but must not use up a queued
                    // one-shot rule.
                    if st.blackout.is_none() && st.take_reorder() {
                        events.reverse();
                    }
                    return Outcome::Respond(events_response(events, &queue_id));
                }
            }
            if dont_block || Instant::now() >= deadline {
                return Outcome::Respond(events_response(Vec::new(), &queue_id));
            }
            tokio::select! {
                _ = changes.changed() => {}
                () = tokio::time::sleep_until(deadline) => {}
                _ = shutdown.changed() => return Outcome::Drop,
            }
        }
    }

    fn delete_queue(&self, req: &Request) -> Response {
        let Some(queue_id) = req.param("queue_id") else {
            return error_json(
                400,
                "REQUEST_VARIABLE_MISSING",
                "Missing 'queue_id' argument",
            );
        };
        let removed = self.lock().queues.remove(&queue_id).is_some();
        self.notify();
        if removed {
            ok_json(json!({}))
        } else {
            bad_queue(&queue_id)
        }
    }

    fn parse_narrow_window(
        req: &Request,
    ) -> Result<(Vec<Value>, String, bool, usize, usize), Response> {
        let num = |name: &str| -> usize {
            req.param(name)
                .and_then(|v| v.parse().ok())
                .unwrap_or_default()
        };
        let narrow = parse_narrow(req)?;
        let anchor = req.param("anchor").unwrap_or_else(|| "newest".to_owned());
        let include_anchor = req.param("include_anchor").as_deref() != Some("false");
        Ok((
            narrow,
            anchor,
            include_anchor,
            num("num_before"),
            num("num_after"),
        ))
    }

    fn narrow_window<'a>(
        st: &'a State,
        narrow: &[Value],
        anchor: &str,
        include_anchor: bool,
        num_before: usize,
        num_after: usize,
    ) -> Window<'a> {
        let me = st.config.user_id;
        let matching: Vec<&Value> = st
            .messages
            .iter()
            .filter(|m| narrow.iter().all(|term| matches_term(m, term, me)))
            .collect();
        window(&matching, anchor, include_anchor, num_before, num_after)
    }

    fn get_messages(&self, req: &Request) -> Response {
        let (narrow, anchor, include_anchor, num_before, num_after) =
            match Self::parse_narrow_window(req) {
                Ok(parsed) => parsed,
                Err(resp) => return resp,
            };
        let st = self.lock();
        let win = Self::narrow_window(&st, &narrow, &anchor, include_anchor, num_before, num_after);
        let mut out: Vec<Value> = win.out.iter().map(|m| (*m).clone()).collect();
        if req.param("apply_markdown").as_deref() == Some("false") {
            for message in &mut out {
                message["content"] = json!(st.raw_content(message));
            }
        }
        ok_json(json!({
            "messages": out,
            "found_anchor": win.anchor_msg.is_some(),
            "found_oldest": win.found_oldest,
            "found_newest": win.found_newest,
            "history_limited": false,
        }))
    }

    /// `GET /users/me/{stream_id}/topics`: distinct `subject`s of the Channel's messages with
    /// their highest message id, newest first. The empty Topic is returned as `""` when the
    /// client sends `allow_empty_topic_name=true`, and as `"general chat"` otherwise, as
    /// Zulip does.
    fn channel_topics(&self, req: &Request, raw_id: &str) -> Response {
        let Ok(stream_id) = raw_id.parse::<u64>() else {
            return error_json(400, "BAD_REQUEST", "Invalid channel ID");
        };
        let allow_empty = req.param("allow_empty_topic_name").as_deref() == Some("true");
        let st = self.lock();
        let mut topics: Vec<(String, u64)> = Vec::new();
        for m in &st.messages {
            if is_direct(m) || m.get("stream_id").and_then(Value::as_u64) != Some(stream_id) {
                continue;
            }
            let mut name = m
                .get("subject")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            if name.is_empty() && !allow_empty {
                name = EMPTY_TOPIC_DISPLAY_NAME.to_owned();
            }
            let id = message_id(m);
            match topics
                .iter_mut()
                .find(|(n, _)| n.eq_ignore_ascii_case(&name))
            {
                Some((_, max)) => *max = (*max).max(id),
                None => topics.push((name, id)),
            }
        }
        drop(st);
        topics.sort_by_key(|(_, max)| std::cmp::Reverse(*max));
        let topics: Vec<Value> = topics
            .into_iter()
            .map(|(name, max_id)| json!({"name": name, "max_id": max_id}))
            .collect();
        ok_json(json!({ "topics": topics }))
    }

    /// `POST /messages`. From feature level 529 on, a repeated `Idempotency-Key` gets the first
    /// answer again and sends nothing.
    fn send_message(&self, req: &Request) -> Response {
        let key = req.header(zapi::IDEMPOTENCY_KEY_HEADER);
        let honoured = {
            let mut st = self.lock();
            st.send_requests.push(SendRequest {
                content: req.param("content").unwrap_or_default(),
                queue_id: req.param("queue_id"),
                local_id: req.param("local_id"),
                idempotency_key: key.map(str::to_owned),
            });
            st.config.feature_level >= zapi::IDEMPOTENCY_KEY_FEATURE_LEVEL
        };
        let Some(key) = key.filter(|_| honoured) else {
            return self.send_new_message(req);
        };
        if !is_uuid(key) {
            return error_json(
                400,
                "INVALID_IDEMPOTENCY_KEY",
                "Invalid UUID in Idempotency-Key header",
            );
        }
        let key = key.to_ascii_lowercase();
        if let Some((status, body)) = self.lock().idempotent_answers.get(&key) {
            return Response {
                status: *status,
                body: body.clone(),
                ..Response::json(200, &Value::Null)
            };
        }
        let resp = self.send_new_message(req);
        self.lock()
            .idempotent_answers
            .insert(key, (resp.status, resp.body.clone()));
        resp
    }

    fn send_new_message(&self, req: &Request) -> Response {
        let kind = req.param("type").unwrap_or_default();
        let to = req.param("to").unwrap_or_default();
        let content = req.param("content").unwrap_or_default();
        let mut st = self.lock();
        let me = st.config.user_id;
        let id = st.next_message_id;
        let mut message = match kind.as_str() {
            "channel" | "stream" => {
                let topic = req
                    .param("topic")
                    .or_else(|| req.param("subject"))
                    .unwrap_or_default();
                let Ok(stream_id) = to.parse::<u64>() else {
                    return error_json(400, "BAD_REQUEST", "Channel does not exist");
                };
                let name = st.channel_name(stream_id);
                fixtures::channel_message(id, stream_id, &name, &topic, &content)
            }
            "direct" | "private" => {
                let mut users: Vec<u64> = serde_json::from_str(&to).unwrap_or_default();
                if users.is_empty() {
                    return error_json(400, "BAD_REQUEST", "Invalid direct message recipients");
                }
                users.push(me);
                users.sort_unstable();
                users.dedup();
                fixtures::direct_message(id, me, &users, &content)
            }
            _ => return error_json(400, "BAD_REQUEST", "Invalid message type"),
        };
        message["sender_id"] = json!(me);
        message["sender_full_name"] = json!("Mock User");
        message["timestamp"] = json!(unix_now());
        st.next_message_id += 1;
        st.raw_contents.insert(id, content);
        st.messages.push(message.clone());
        let local_id = req.param("local_id");
        let target_queue = req.param("queue_id");
        for (qid, queue) in st.queues.iter_mut().filter(|(_, q)| !q.expired) {
            let mut event = json!({"type": "message", "message": message, "flags": ["read"]});
            if let (Some(local), Some(target)) = (&local_id, &target_queue)
                && target == qid
            {
                event["local_message_id"] = json!(local);
            }
            queue.push(event);
        }
        drop(st);
        self.notify();
        ok_json(json!({ "id": id }))
    }

    fn update_flags(&self, req: &Request) -> Response {
        let ids: Vec<u64> = req
            .param("messages")
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        let op = req.param("op").unwrap_or_default();
        let flag = req.param("flag").unwrap_or_default();
        if !matches!(op.as_str(), "add" | "remove") || flag.is_empty() {
            return error_json(400, "BAD_REQUEST", "Invalid flag operation");
        }
        let changed = self.lock().apply_flags(&ids, op == "add", &flag);
        self.notify();
        ok_json(json!({
            "messages": changed,
            "ignored_because_not_subscribed_channels": [],
        }))
    }

    /// `POST /messages/flags/narrow`: applies `op` for `flag` to the window of matching
    /// messages around `anchor`.
    fn update_flags_for_narrow(&self, req: &Request) -> Response {
        let op = req.param("op").unwrap_or_default();
        let flag = req.param("flag").unwrap_or_default();
        if !matches!(op.as_str(), "add" | "remove") || flag.is_empty() {
            return error_json(400, "BAD_REQUEST", "Invalid flag operation");
        }
        let (narrow, anchor, include_anchor, num_before, num_after) =
            match Self::parse_narrow_window(req) {
                Ok(parsed) => parsed,
                Err(resp) => return resp,
            };
        let add = op == "add";
        let mut st = self.lock();
        let (processed, found_oldest, found_newest) = {
            let win =
                Self::narrow_window(&st, &narrow, &anchor, include_anchor, num_before, num_after);
            let ids: Vec<u64> = win.out.iter().map(|m| message_id(m)).collect();
            (ids, win.found_oldest, win.found_newest)
        };
        let updated: Vec<u64> = processed
            .iter()
            .copied()
            .filter(|id| {
                st.messages
                    .iter()
                    .find(|m| message_id(m) == *id)
                    .is_some_and(|m| has_flag(m, &flag) != add)
            })
            .collect();
        if !updated.is_empty() {
            st.apply_flags(&updated, add, &flag);
        }
        drop(st);
        self.notify();
        ok_json(json!({
            "processed_count": processed.len(),
            "updated_count": updated.len(),
            "first_processed_id": processed.first(),
            "last_processed_id": processed.last(),
            "found_oldest": found_oldest,
            "found_newest": found_newest,
        }))
    }

    /// `PATCH /messages/{id}`: a content edit, a Topic or Channel move, or both, reported
    /// as one `update_message` event as Zulip does.
    fn update_message(&self, req: &Request, id: u64) -> Response {
        let content = req.param("content");
        let new_topic = req.param("topic");
        let new_stream = match req.param("stream_id").map(|v| v.parse::<u64>()) {
            None => None,
            Some(Ok(v)) => Some(v),
            Some(Err(_)) => return error_json(400, "BAD_REQUEST", "Invalid channel ID"),
        };
        let mode = req
            .param("propagate_mode")
            .unwrap_or_else(|| "change_one".to_owned());
        if !matches!(mode.as_str(), "change_one" | "change_later" | "change_all") {
            return error_json(400, "BAD_REQUEST", "Invalid propagate_mode");
        }
        if content.is_none() && new_topic.is_none() && new_stream.is_none() {
            return error_json(400, "BAD_REQUEST", "Nothing to change");
        }
        let mut st = self.lock();
        let me = st.config.user_id;
        let Some(target) = st.messages.iter().find(|m| message_id(m) == id).cloned() else {
            return error_json(404, "BAD_REQUEST", "Invalid message(s)");
        };
        let moving = new_topic.is_some() || new_stream.is_some();
        let Some(old_stream) = channel_of(&target) else {
            if moving {
                return error_json(400, "BAD_REQUEST", "Direct messages cannot be moved");
            }
            drop(st);
            return self.edit_only(id, content.unwrap_or_default());
        };
        let now = unix_now();
        let mut event = json!({
            "type": "update_message",
            "user_id": me,
            "message_id": id,
            "message_ids": [id],
            "stream_id": old_stream,
            "rendering_only": false,
            "edit_timestamp": now,
            "flags": target.get("flags").cloned().unwrap_or_else(|| json!([])),
        });
        if let Some(text) = &content {
            let html = format!("<p>{}</p>", fixtures::escape_html(text));
            if let Some(m) = st.message_mut(id) {
                m["content"] = json!(html);
                m["last_edit_timestamp"] = json!(now);
            }
            st.raw_contents.insert(id, text.clone());
            event["rendered_content"] = json!(html);
        }
        if moving {
            let orig_topic = target
                .get("subject")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let to_stream = new_stream.unwrap_or(old_stream);
            let to_topic = new_topic.unwrap_or_else(|| orig_topic.clone());
            let to_name = st.channel_name(to_stream);
            let in_thread = |m: &Value| {
                channel_of(m) == Some(old_stream)
                    && m.get("subject")
                        .and_then(Value::as_str)
                        .is_some_and(|t| t.eq_ignore_ascii_case(&orig_topic))
            };
            let mut ids: Vec<u64> = st
                .messages
                .iter()
                .filter(|m| match mode.as_str() {
                    "change_all" => in_thread(m),
                    "change_later" => in_thread(m) && message_id(m) >= id,
                    _ => message_id(m) == id,
                })
                .map(message_id)
                .collect();
            ids.sort_unstable();
            for m in st
                .messages
                .iter_mut()
                .filter(|m| ids.contains(&message_id(m)))
            {
                m["subject"] = json!(to_topic);
                m["stream_id"] = json!(to_stream);
                m["display_recipient"] = json!(to_name);
            }
            event["message_ids"] = json!(ids);
            event["orig_subject"] = json!(orig_topic);
            event["subject"] = json!(to_topic);
            event["propagate_mode"] = json!(mode);
            if to_stream != old_stream {
                event["new_stream_id"] = json!(to_stream);
            }
        }
        st.broadcast(&event);
        drop(st);
        self.notify();
        ok_json(json!({}))
    }

    /// A content edit of a Direct Message.
    fn edit_only(&self, id: u64, text: String) -> Response {
        let html = format!("<p>{}</p>", fixtures::escape_html(&text));
        let mut st = self.lock();
        let found = st.edit_content(id, &html, Some(unix_now()));
        if found {
            st.raw_contents.insert(id, text);
        }
        drop(st);
        self.notify();
        if found {
            ok_json(json!({}))
        } else {
            error_json(404, "BAD_REQUEST", "Invalid message(s)")
        }
    }

    /// `GET /messages/{id}`: the stored message plus the Markdown it was sent or edited with.
    fn get_message(&self, id: u64) -> Response {
        let st = self.lock();
        let Some(message) = st.messages.iter().find(|m| message_id(m) == id) else {
            return error_json(404, "BAD_REQUEST", "Invalid message(s)");
        };
        let raw_content = st.raw_content(message);
        ok_json(json!({ "raw_content": raw_content, "message": message }))
    }

    /// `POST /user_uploads`: stores the first file part of a `multipart/form-data` body
    /// byte for byte and answers with its path.
    fn upload_file(&self, req: &Request) -> Response {
        let Some(boundary) = req.header("content-type").and_then(multipart_boundary) else {
            return error_json(400, "BAD_REQUEST", "Invalid multipart boundary");
        };
        let Some((name, bytes)) = multipart_file(&req.body, &boundary) else {
            return error_json(400, "BAD_REQUEST", "No file in upload");
        };
        let safe_name = sanitize_filename(&name);
        let mut st = self.lock();
        let id = st.next_upload_id;
        st.next_upload_id += 1;
        let path = format!("/user_uploads/1/{id}/{safe_name}");
        st.uploads.insert(path.clone(), bytes);
        ok_json(json!({ "url": path, "filename": safe_name }))
    }

    /// `POST /users/me/avatar`: makes the file part of a `multipart/form-data` body the mock user's
    /// profile picture, served under `/user_avatars/`. Like Zulip it goes by the extension of the
    /// filename, takes up to 5 MiB, and does not look at the bytes here.
    fn upload_avatar(&self, req: &Request) -> Response {
        let Some(boundary) = req.header("content-type").and_then(multipart_boundary) else {
            return error_json(400, "BAD_REQUEST", "Invalid multipart boundary");
        };
        let Some((name, bytes)) = multipart_file(&req.body, &boundary) else {
            return error_json(400, "BAD_REQUEST", "You must upload exactly one avatar.");
        };
        let mut st = self.lock();
        if st.config.realm_avatar_changes_disabled {
            return avatar_changes_disabled();
        }
        if bytes.len() > MAX_AVATAR_BYTES {
            let msg = "Uploaded file is larger than the allowed limit of 5 MiB";
            return error_json(400, "BAD_REQUEST", msg);
        }
        let extension = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
        if !matches!(
            extension.as_deref(),
            Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "avif" | "heic" | "tiff")
        ) {
            return error_json(400, "BAD_IMAGE", "Invalid image format");
        }
        let url = st.change_avatar(Some((name, bytes)));
        drop(st);
        self.notify();
        ok_json(json!({ "avatar_url": url }))
    }

    /// `DELETE /users/me/avatar`. Without an uploaded picture nothing changes, and no event is
    /// queued.
    fn delete_avatar(&self) -> Response {
        let mut st = self.lock();
        if st.config.realm_avatar_changes_disabled {
            return avatar_changes_disabled();
        }
        let url = if st.uploaded_avatar.is_some() {
            st.change_avatar(None)
        } else {
            st.avatar_url()
        };
        drop(st);
        self.notify();
        ok_json(json!({ "avatar_url": url }))
    }

    fn delete_message(&self, id: u64) -> Response {
        let found = self.lock().delete_message(id);
        self.notify();
        if found {
            ok_json(json!({}))
        } else {
            error_json(404, "BAD_REQUEST", "Invalid message(s)")
        }
    }

    fn reaction(&self, req: &Request, id: u64, add: bool) -> Response {
        let Some(emoji_name) = req.param("emoji_name").filter(|n| !n.is_empty()) else {
            return error_json(
                400,
                "REQUEST_VARIABLE_MISSING",
                "Missing 'emoji_name' argument",
            );
        };
        let mut st = self.lock();
        let reaction = Reaction {
            user_id: st.config.user_id,
            emoji_code: req
                .param("emoji_code")
                .unwrap_or_else(|| emoji_name.clone()),
            emoji_name,
            reaction_type: req
                .param("reaction_type")
                .unwrap_or_else(|| "unicode_emoji".to_owned()),
        };
        let result = st.set_reaction(id, add, &reaction);
        drop(st);
        self.notify();
        match result {
            Some(_) => ok_json(json!({})),
            None => error_json(404, "BAD_REQUEST", "Invalid message(s)"),
        }
    }

    /// `POST /typing` for the mock user. Channel typing needs `stream_id` and `topic`;
    /// direct typing needs `to`, a JSON list of user ids.
    fn typing(&self, req: &Request) -> Response {
        let start = match req.param("op").as_deref() {
            Some("start") => true,
            Some("stop") => false,
            _ => return error_json(400, "BAD_REQUEST", "Invalid 'op' argument"),
        };
        let kind = req.param("type").unwrap_or_else(|| "direct".to_owned());
        let mut st = self.lock();
        let me = st.config.user_id;
        let target = match kind.as_str() {
            "channel" | "stream" => {
                let Some(stream_id) = req.param("stream_id").and_then(|v| v.parse::<u64>().ok())
                else {
                    return error_json(400, "BAD_REQUEST", "Missing or invalid 'stream_id'");
                };
                let Some(topic) = req.param("topic") else {
                    return error_json(400, "REQUEST_VARIABLE_MISSING", "Missing 'topic' argument");
                };
                json!({"message_type": "stream", "stream_id": stream_id, "topic": topic})
            }
            "direct" | "private" => {
                let mut users: Vec<u64> = req
                    .param("to")
                    .and_then(|raw| serde_json::from_str(&raw).ok())
                    .unwrap_or_default();
                if users.is_empty() {
                    return error_json(400, "BAD_REQUEST", "Invalid 'to' argument");
                }
                users.push(me);
                users.sort_unstable();
                users.dedup();
                let email = st.config.username.clone();
                let recipients: Vec<Value> = users
                    .iter()
                    .map(|u| {
                        let email = if *u == me { email.as_str() } else { "" };
                        json!({"user_id": u, "email": email})
                    })
                    .collect();
                json!({"message_type": "direct", "recipients": recipients})
            }
            _ => return error_json(400, "BAD_REQUEST", "Invalid 'type' argument"),
        };
        st.typing(me, start, target);
        drop(st);
        self.notify();
        ok_json(json!({}))
    }

    fn user_topic(&self, req: &Request) -> Response {
        let Some(stream_id) = req.param("stream_id").and_then(|v| v.parse::<u64>().ok()) else {
            return error_json(400, "BAD_REQUEST", "Missing or invalid 'stream_id'");
        };
        let Some(topic) = req.param("topic") else {
            return error_json(400, "REQUEST_VARIABLE_MISSING", "Missing 'topic' argument");
        };
        let Some(policy) = req
            .param("visibility_policy")
            .and_then(|v| v.parse::<u8>().ok())
            .filter(|p| *p <= 3)
        else {
            return error_json(400, "BAD_REQUEST", "Invalid 'visibility_policy'");
        };
        self.lock().set_user_topic(stream_id, &topic, policy);
        self.notify();
        ok_json(json!({}))
    }

    /// `POST /users/me/subscriptions`. Subscribes the mock user to Channels that exist. Zulip
    /// creates the others, which the mock does not model: it answers 400. A private Channel the
    /// user is not in is refused with `authorization_errors_fatal`, else listed under
    /// `unauthorized`.
    fn subscribe(&self, req: &Request) -> Response {
        let entries = json_list(req, "subscriptions");
        let names = entries.iter().flatten().map(|e| e.get("name")?.as_str());
        let Some(names) = names.collect::<Option<Vec<_>>>().filter(|n| !n.is_empty()) else {
            return error_json(400, "BAD_REQUEST", "Missing or invalid 'subscriptions'");
        };
        // Zulip's default is true.
        let fatal = req.param("authorization_errors_fatal").as_deref() != Some("false");
        let mut st = self.lock();
        let (mut allowed, mut refused) = (Vec::new(), Vec::new());
        for name in names {
            let Some(channel) = st.channels.by_name(name) else {
                return error_json(400, "BAD_REQUEST", "Channel does not exist");
            };
            let id = channel_id(channel);
            let name = channel_field(channel, "name").to_owned();
            if channel_flag(channel, "invite_only") && !st.channels.is_subscribed(id) {
                refused.push(name);
            } else {
                allowed.push((id, name));
            }
        }
        if fatal && !refused.is_empty() {
            return error_json(400, "BAD_REQUEST", "Unable to access channel");
        }
        let (mut added, mut already) = (Vec::new(), Vec::new());
        for (id, name) in allowed {
            if st.subscribe(id) {
                added.push(name);
            } else {
                already.push(name);
            }
        }
        let me = st.config.user_id.to_string();
        drop(st);
        self.notify();
        let of_me = |names: Vec<String>| match names.is_empty() {
            true => json!({}),
            false => json!({ me.clone(): names }),
        };
        ok_json(json!({
            "subscribed": of_me(added),
            "already_subscribed": of_me(already),
            "unauthorized": refused,
        }))
    }

    /// `DELETE /users/me/subscriptions`.
    fn unsubscribe(&self, req: &Request) -> Response {
        let names = json_list(req, "subscriptions");
        let names = names.iter().flatten().map(Value::as_str);
        let Some(names) = names.collect::<Option<Vec<_>>>().filter(|n| !n.is_empty()) else {
            return error_json(400, "BAD_REQUEST", "Missing or invalid 'subscriptions'");
        };
        let mut st = self.lock();
        let found = names.into_iter().map(|name| {
            let channel = st.channels.by_name(name)?;
            Some((
                channel_id(channel),
                channel_field(channel, "name").to_owned(),
            ))
        });
        let Some(found) = found.collect::<Option<Vec<_>>>() else {
            return error_json(400, "BAD_REQUEST", "Channel does not exist");
        };
        let (mut removed, mut not_removed) = (Vec::new(), Vec::new());
        for (id, name) in found {
            if st.unsubscribe(id) {
                removed.push(name);
            } else {
                not_removed.push(name);
            }
        }
        drop(st);
        self.notify();
        ok_json(json!({"removed": removed, "not_removed": not_removed}))
    }

    /// `POST /users/me/subscriptions/properties`, for `is_muted` and `color`.
    fn subscription_properties(&self, req: &Request) -> Response {
        enum PropertyChange {
            Muted(bool),
            Color(String),
        }
        let entries = json_list(req, "subscription_data");
        let changes = entries.iter().flatten().map(|e| {
            let id = e.get("stream_id")?.as_u64()?;
            let change = match e.get("property")?.as_str()? {
                "is_muted" => PropertyChange::Muted(e.get("value")?.as_bool()?),
                "color" => {
                    let color = e.get("value")?.as_str()?;
                    let hex = color.strip_prefix('#')?;
                    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                        return None;
                    }
                    PropertyChange::Color(color.to_ascii_lowercase())
                }
                _ => return None,
            };
            Some((id, change))
        });
        let Some(changes) = changes
            .collect::<Option<Vec<_>>>()
            .filter(|c| !c.is_empty())
        else {
            return error_json(400, "BAD_REQUEST", "Missing or invalid 'subscription_data'");
        };
        let mut st = self.lock();
        for (id, _) in &changes {
            if !st.channels.is_subscribed(*id) {
                let msg = format!("Not subscribed to channel ID {id}");
                return error_json(400, "BAD_REQUEST", &msg);
            }
        }
        for (id, change) in changes {
            match change {
                PropertyChange::Muted(muted) => {
                    st.set_channel_muted(id, muted);
                }
                PropertyChange::Color(color) => {
                    st.set_channel_color(id, &color);
                }
            }
        }
        drop(st);
        self.notify();
        ok_json(json!({}))
    }

    fn submessage(&self, req: &Request) -> Response {
        let Some(id) = req.param("message_id").and_then(|v| v.parse::<u64>().ok()) else {
            return error_json(400, "BAD_REQUEST", "Missing or invalid 'message_id'");
        };
        let (Some(msg_type), Some(content)) = (req.param("msg_type"), req.param("content")) else {
            return error_json(
                400,
                "REQUEST_VARIABLE_MISSING",
                "Missing 'msg_type' or 'content' argument",
            );
        };
        let mut st = self.lock();
        let me = st.config.user_id;
        let result = st.append_submessage(id, me, &msg_type, &content);
        drop(st);
        self.notify();
        match result {
            Some(_) => ok_json(json!({})),
            None => error_json(404, "BAD_REQUEST", "Invalid message(s)"),
        }
    }

    fn create_reminder(&self, req: &Request) -> Response {
        let message = req.param("message_id").and_then(|v| v.parse().ok());
        let at = req.param("scheduled_delivery_timestamp");
        let (Some(message), Some(at)) = (message, at.and_then(|v| v.parse().ok())) else {
            return error_json(400, "BAD_REQUEST", "Missing or invalid argument");
        };
        let mut st = self.lock();
        if !st.messages.iter().any(|m| message_id(m) == message) {
            return error_json(400, "BAD_REQUEST", "Invalid message(s)");
        }
        st.reminders.push(Reminder {
            message_id: message,
            scheduled_delivery_timestamp: at,
        });
        ok_json(json!({"reminder_id": st.reminders.len()}))
    }

    fn list_reminders(&self) -> Response {
        let st = self.lock();
        let reminders: Vec<Value> = (1..)
            .zip(&st.reminders)
            .map(|(id, r)| {
                json!({
                    "reminder_id": id,
                    "type": "private",
                    "to": [st.config.user_id],
                    "content": "",
                    "rendered_content": "",
                    "scheduled_delivery_timestamp": r.scheduled_delivery_timestamp,
                    "failed": false,
                    "reminder_target_message_id": r.message_id,
                })
            })
            .collect();
        ok_json(json!({"reminders": reminders}))
    }

    /// Serves a file to anyone, as a CDN would, and records whether credentials were sent.
    fn public_emoji(&self, req: &Request) -> Response {
        let mut st = self.lock();
        st.public_emoji_requests.push(PublicEmojiRequest {
            path: req.path.clone(),
            had_authorization: req.header("authorization").is_some(),
        });
        match st.public_emoji.get(&req.path) {
            Some(PublicEmoji::Bytes(bytes)) => Response::bytes(bytes.clone()),
            Some(PublicEmoji::Redirect(location)) => {
                let mut resp = Response::bytes(Vec::new());
                resp.status = 302;
                resp.headers.push(("Location", location.clone()));
                resp
            }
            None => error_json(404, "BAD_REQUEST", "File not found"),
        }
    }

    fn download(&self, req: &Request) -> Response {
        if !self.is_authorized(req) {
            return unauthorized();
        }
        match self.lock().uploads.get(&req.path) {
            Some(bytes) => Response::bytes(bytes.clone()),
            None => error_json(404, "BAD_REQUEST", "File not found"),
        }
    }
}

/// Splits `value` on `;` outside double-quoted strings. `None` when a quote is unclosed.
/// A backslash escapes the next character inside quotes.
fn split_params(value: &str) -> Option<Vec<&str>> {
    let mut out = Vec::new();
    let (mut start, mut quoted, mut escaped) = (0, false, false);
    for (i, c) in value.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            ';' if !quoted => {
                out.push(&value[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if quoted {
        return None;
    }
    out.push(&value[start..]);
    Some(out)
}

/// The value of one `key=value` parameter, unquoted when it is a quoted string.
fn param_value(token: &str, key: &str) -> Option<String> {
    let (k, v) = token.split_once('=')?;
    if !k.trim_matches([' ', '\t']).eq_ignore_ascii_case(key) {
        return None;
    }
    let v = v.trim_matches([' ', '\t']);
    let Some(inner) = v.strip_prefix('"') else {
        return Some(v.to_owned());
    };
    let inner = inner.strip_suffix('"')?;
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        out.push(if c == '\\' { chars.next()? } else { c });
    }
    Some(out)
}

/// The `boundary` parameter of a `multipart/form-data` content type.
fn multipart_boundary(content_type: &str) -> Option<String> {
    let parts = split_params(content_type)?;
    let (media, params) = parts.split_first()?;
    if !media.trim().eq_ignore_ascii_case("multipart/form-data") {
        return None;
    }
    let boundary = params.iter().find_map(|p| param_value(p, "boundary"))?;
    (!boundary.is_empty() && !boundary.contains(['\r', '\n'])).then_some(boundary)
}

fn find_bytes(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || from > hay.len() {
        return None;
    }
    hay[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|i| i + from)
}

/// What follows a delimiter: the end of its line, or `--` for the closing delimiter.
/// `Some((true, after))` is the closing delimiter.
fn delimiter_tail(body: &[u8], at: usize) -> Option<(bool, usize)> {
    let rest = &body[at..];
    if rest.starts_with(b"--") {
        return Some((true, at + 2));
    }
    let ws = rest
        .iter()
        .take_while(|b| matches!(b, b' ' | b'\t'))
        .count();
    rest[ws..]
        .starts_with(b"\r\n")
        .then_some((false, at + ws + 2))
}

/// The filename and content of the first part with a `filename=` (or `name="file"`)
/// disposition. File bytes are never decoded as text. Later delimiters are matched as
/// `\r\n--boundary` followed by a line end or `--`, so payload bytes stay intact.
fn multipart_file(body: &[u8], boundary: &str) -> Option<(String, Vec<u8>)> {
    let first = format!("--{boundary}").into_bytes();
    let delim = format!("\r\n--{boundary}").into_bytes();
    if !body.starts_with(&first) {
        return None;
    }
    let (mut closing, mut pos) = delimiter_tail(body, first.len())?;
    while !closing {
        // Search from `pos - 2` so a delimiter right after an empty part still has its CRLF.
        let mut from = pos.saturating_sub(2);
        let (end, next_closing, next_pos) = loop {
            let at = find_bytes(body, &delim, from)?;
            if let Some((c, after)) = delimiter_tail(body, at + delim.len()) {
                break (at, c, after);
            }
            from = at + 1;
        };
        let part = &body[pos..end.max(pos)];
        if let Some(found) = parse_part(part) {
            return Some(found);
        }
        closing = next_closing;
        pos = next_pos;
    }
    None
}

/// `(filename, data)` of a part that carries a file.
fn parse_part(part: &[u8]) -> Option<(String, Vec<u8>)> {
    let (head, data) = match find_bytes(part, b"\r\n\r\n", 0) {
        Some(split) => (&part[..split], &part[split + 4..]),
        None if part.starts_with(b"\r\n") => (&part[..0], &part[2..]),
        None => return None,
    };
    let head = String::from_utf8_lossy(head);
    let line = head.lines().find(|l| {
        l.get(..20)
            .is_some_and(|p| p.eq_ignore_ascii_case("content-disposition:"))
    })?;
    let tokens = split_params(line.get(20..)?)?;
    let find = |key: &str| tokens.iter().skip(1).find_map(|t| param_value(t, key));
    let name =
        find("filename").or_else(|| (find("name").as_deref() == Some("file")).then(String::new))?;
    Some((name, data.to_vec()))
}

/// A basename of ASCII letters, digits, `.`, `_` and `-`: anything else becomes `_`, then
/// leading dots and `..` are removed. Falls back to `upload.bin`.
fn sanitize_filename(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let mut cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    while cleaned.contains("..") {
        cleaned = cleaned.replace("..", ".");
    }
    let cleaned = cleaned.trim_start_matches('.');
    if cleaned.is_empty() {
        "upload.bin".to_owned()
    } else {
        cleaned.to_owned()
    }
}

/// `(id, rest)` for `/api/v1/messages/{id}` (rest `""`) and `/api/v1/messages/{id}/{rest}`.
fn message_route(path: &str) -> Option<(u64, &str)> {
    let tail = path.strip_prefix("/api/v1/messages/")?;
    let (id, rest) = tail.split_once('/').unwrap_or((tail, ""));
    Some((id.parse().ok()?, rest))
}

/// The `{stream_id}` segment of `/api/v1/users/me/{stream_id}/topics`, unparsed.
fn topics_stream_id(path: &str) -> Option<&str> {
    path.strip_prefix("/api/v1/users/me/")?
        .strip_suffix("/topics")
        .filter(|id| !id.is_empty() && !id.contains('/'))
}

fn avatar_changes_disabled() -> Response {
    let msg = "Avatar changes are disabled in this organization.";
    error_json(400, "BAD_REQUEST", msg)
}

fn unauthorized() -> Response {
    error_json(401, "UNAUTHORIZED", "Invalid API key")
}

fn event_id(event: &Value) -> i64 {
    event.get("id").and_then(Value::as_i64).unwrap_or(-1)
}

fn events_response(events: Vec<Value>, queue_id: &str) -> Response {
    ok_json(json!({ "events": events, "queue_id": queue_id }))
}

/// The highest `submessages[].id` of a message, 0 when it has none.
fn max_submessage_id(message: &Value) -> u64 {
    message
        .get("submessages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|sub| sub.get("id").and_then(Value::as_u64))
        .max()
        .unwrap_or(0)
}

/// The slice of `matching` that a `GET /messages` style request selects.
struct Window<'a> {
    out: Vec<&'a Value>,
    anchor_msg: Option<&'a Value>,
    found_oldest: bool,
    found_newest: bool,
}

fn window<'a>(
    matching: &[&'a Value],
    anchor: &str,
    include_anchor: bool,
    num_before: usize,
    num_after: usize,
) -> Window<'a> {
    // `oldest` sorts before every id and `newest` (also the fallback when nothing is
    // unread) after every id, so neither has an anchor message.
    let pivot_id: u64 = match anchor {
        "oldest" => 0,
        "first_unread" => matching
            .iter()
            .find(|m| !has_flag(m, "read"))
            .map_or(u64::MAX, |m| message_id(m)),
        "newest" => u64::MAX,
        other => other.parse().unwrap_or(u64::MAX),
    };
    let before: Vec<&Value> = matching
        .iter()
        .copied()
        .filter(|m| message_id(m) < pivot_id)
        .collect();
    let anchor_msg = matching.iter().copied().find(|m| message_id(m) == pivot_id);
    let after: Vec<&Value> = matching
        .iter()
        .copied()
        .filter(|m| message_id(m) > pivot_id)
        .collect();
    let mut out: Vec<&Value> = before[before.len().saturating_sub(num_before)..].to_vec();
    if include_anchor && let Some(m) = anchor_msg {
        out.push(m);
    }
    out.extend(after.iter().take(num_after));
    let found_oldest = matching.is_empty()
        || (before.len() <= num_before
            && (include_anchor || anchor_msg.is_none() || num_before > 0));
    let found_newest = matching.is_empty()
        || (after.len() <= num_after && (include_anchor || anchor_msg.is_none() || num_after > 0));
    Window {
        out,
        anchor_msg,
        found_oldest,
        found_newest,
    }
}

/// Parses the `narrow` form parameter. An absent parameter is the empty narrow (Combined
/// Feed); a value that is not a JSON array is a 400.
fn has_narrow_operator(req: &Request, operator: &str) -> bool {
    parse_narrow(req).is_ok_and(|terms| terms.iter().any(|term| term["operator"] == operator))
}

fn parse_narrow(req: &Request) -> Result<Vec<Value>, Response> {
    let Some(raw) = req.param("narrow") else {
        return Ok(Vec::new());
    };
    match serde_json::from_str::<Value>(&raw) {
        Ok(Value::Array(terms)) => Ok(terms),
        _ => Err(error_json(
            400,
            "BAD_REQUEST",
            "Argument 'narrow' is not a valid JSON list",
        )),
    }
}

fn has_flag(message: &Value, flag: &str) -> bool {
    message
        .get("flags")
        .and_then(Value::as_array)
        .is_some_and(|f| f.iter().any(|v| v.as_str() == Some(flag)))
}

/// Applies one narrow term (`{"operator","operand","negated"}` or legacy `[op, operand]`).
/// Unknown operators, unknown `is:`/`has:` operands, operands of the wrong type, and
/// malformed terms match nothing, whether negated or not.
fn matches_term(message: &Value, term: &Value, me: u64) -> bool {
    let (operator, operand, negated) = match term {
        Value::Object(map) => (
            map.get("operator").and_then(Value::as_str).unwrap_or(""),
            map.get("operand").cloned().unwrap_or(Value::Null),
            map.get("negated").and_then(Value::as_bool).unwrap_or(false),
        ),
        Value::Array(pair) if pair.len() == 2 => {
            (pair[0].as_str().unwrap_or(""), pair[1].clone(), false)
        }
        _ => return false,
    };
    let is_private = is_direct(message);
    let str_field = |name: &str| message.get(name).and_then(Value::as_str).unwrap_or("");
    let content = str_field("content");
    let stream_id = message.get("stream_id").and_then(Value::as_u64);
    let sender_id = message.get("sender_id").and_then(Value::as_u64);
    let hit = match operator {
        "channel" | "stream" => match &operand {
            Value::Number(n) => !is_private && n.as_u64().is_some_and(|id| stream_id == Some(id)),
            Value::String(s) => {
                !is_private
                    && (str_field("display_recipient").eq_ignore_ascii_case(s)
                        || s.parse::<u64>()
                            .ok()
                            .is_some_and(|id| stream_id == Some(id)))
            }
            _ => return false,
        },
        "topic" | "subject" => {
            let Some(t) = operand.as_str() else {
                return false;
            };
            !is_private && str_field("subject").eq_ignore_ascii_case(t)
        }
        "dm" | "direct" | "pm-with" => {
            if !matches!(
                operand,
                Value::Array(_) | Value::String(_) | Value::Number(_)
            ) {
                return false;
            }
            let wanted = user_ids(&operand, me);
            let have = message
                .get("display_recipient")
                .and_then(Value::as_array)
                .map(|people| {
                    let mut ids: Vec<u64> = people
                        .iter()
                        .filter_map(|p| p.get("id").and_then(Value::as_u64))
                        .filter(|id| *id != me)
                        .collect();
                    ids.sort_unstable();
                    ids
                })
                .unwrap_or_default();
            is_private && wanted == have
        }
        "is" => match operand.as_str() {
            Some("dm" | "private") => is_private,
            Some("unread") => !has_flag(message, "read"),
            Some("starred") => has_flag(message, "starred"),
            Some("mentioned") => [
                "mentioned",
                "stream_wildcard_mentioned",
                "topic_wildcard_mentioned",
                "wildcard_mentioned",
            ]
            .iter()
            .any(|f| has_flag(message, f)),
            _ => return false,
        },
        "has" => match operand.as_str() {
            Some("link") => content.contains("<a "),
            Some("image") => content.contains("<img ") || content.contains("message_inline_image"),
            Some("attachment") => content.contains("/user_uploads/"),
            _ => return false,
        },
        "sender" => match &operand {
            Value::Number(n) => n.as_u64().is_some_and(|id| sender_id == Some(id)),
            Value::String(s) => {
                s.parse::<u64>()
                    .ok()
                    .is_some_and(|id| sender_id == Some(id))
                    || (!s.is_empty() && str_field("sender_email").eq_ignore_ascii_case(s))
            }
            _ => return false,
        },
        "search" => {
            let Some(q) = operand.as_str() else {
                return false;
            };
            let q = q.to_lowercase();
            content.to_lowercase().contains(&q) || str_field("subject").to_lowercase().contains(&q)
        }
        _ => return false,
    };
    hit != negated
}

fn user_ids(operand: &Value, me: u64) -> Vec<u64> {
    let mut ids: Vec<u64> = match operand {
        Value::Array(items) => items.iter().filter_map(Value::as_u64).collect(),
        Value::String(s) => s.split(',').filter_map(|p| p.trim().parse().ok()).collect(),
        Value::Number(n) => n.as_u64().into_iter().collect(),
        _ => Vec::new(),
    };
    ids.retain(|id| *id != me);
    ids.sort_unstable();
    ids.dedup();
    ids
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topics_path_parsing_and_invalid_ids() {
        assert_eq!(topics_stream_id("/api/v1/users/me/42/topics"), Some("42"));
        assert_eq!(topics_stream_id("/api/v1/users/me//topics"), None);
        assert_eq!(topics_stream_id("/api/v1/users/me/4/2/topics"), None);
        assert_eq!(topics_stream_id("/api/v1/users/me/subscriptions"), None);

        let (_stop, stop_rx) = watch::channel(false);
        let shared = Shared::new(
            State::new(MockConfig::default(), "http://127.0.0.1".to_owned()),
            stop_rx,
        );
        let req = Request {
            method: "GET".to_owned(),
            path: "/api/v1/users/me/abc/topics".to_owned(),
            query: Vec::new(),
            headers: Vec::new(),
            body: Vec::new(),
        };
        assert_eq!(shared.channel_topics(&req, "abc").status, 400);
        assert_eq!(shared.channel_topics(&req, "-1").status, 400);
        assert_eq!(shared.channel_topics(&req, "5").status, 200);
    }
}
