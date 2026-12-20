//! Shared server state and the endpoint handlers.
//!
//! Nothing here logs. Request bodies, credentials, and message text never leave the process.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::{Value, json};
use tokio::sync::watch;
use tokio::time::Instant;

use crate::fixtures;
use crate::http::{Request, Response};
use crate::{Fault, MockConfig};

const API: &str = "/api/v1";

/// Shown for the empty Topic to clients that do not send `allow_empty_topic_name=true`
/// (Zulip's default `realm_empty_topic_display_name`).
const EMPTY_TOPIC_DISPLAY_NAME: &str = "general chat";

pub(crate) enum Outcome {
    Respond(Response),
    /// Close the connection without answering.
    Drop,
}

struct Rule {
    path_prefix: Option<String>,
    fault: Fault,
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
    rules: Vec<Rule>,
    pub requests: u64,
}

pub(crate) struct Shared {
    pub state: Mutex<State>,
    changed: watch::Sender<u64>,
    shutdown: watch::Receiver<bool>,
}

impl State {
    pub fn new(mut config: MockConfig, realm_url: String) -> Self {
        let fixtures = std::mem::take(&mut config.fixtures);
        let mut messages = fixtures.messages.unwrap_or_else(fixtures::canned_messages);
        messages.sort_by_key(message_id);
        let next_message_id = messages.iter().map(message_id).max().unwrap_or(0) + 1;
        let uploads = fixtures
            .uploads
            .into_iter()
            .map(|(path, bytes)| (format!("/user_uploads/{path}"), bytes))
            .collect();
        let mut config = config;
        config.fixtures = crate::Fixtures {
            server_settings: fixtures.server_settings,
            register: fixtures.register,
            ..crate::Fixtures::default()
        };
        Self {
            config,
            realm_url,
            messages,
            next_message_id: next_message_id.max(1000),
            seed_events: if fixtures.events.is_empty() {
                fixtures::canned_events()
            } else {
                fixtures.events
            },
            queues: BTreeMap::new(),
            next_queue: 1,
            uploads,
            rules: Vec::new(),
            requests: 0,
        }
    }

    pub fn push_rule(&mut self, path_prefix: Option<String>, fault: Fault) {
        self.rules.push(Rule { path_prefix, fault });
    }

    pub fn clear_rules(&mut self) {
        self.rules.clear();
    }

    pub fn add_message(&mut self, message: Value) {
        self.next_message_id = self.next_message_id.max(message_id(&message) + 1);
        self.messages.push(message);
        self.messages.sort_by_key(message_id);
    }

    pub fn enqueue(&mut self, queue_id: &str, events: Vec<Value>) -> Option<Vec<i64>> {
        let queue = self.queues.get_mut(queue_id)?;
        Some(events.into_iter().map(|event| queue.push(event)).collect())
    }

    fn broadcast(&mut self, event: &Value) {
        for queue in self.queues.values_mut().filter(|q| !q.expired) {
            queue.push(event.clone());
        }
    }

    /// Removes and returns the first rule that applies to this request. `OutOfOrderEvents` is
    /// left for the events handler, which knows when a response actually carries events.
    fn take_fault(&mut self, method: &str, path: &str) -> Option<Fault> {
        let pos = self.rules.iter().position(|rule| {
            let path_ok = rule
                .path_prefix
                .as_deref()
                .is_none_or(|prefix| path.starts_with(prefix));
            let kind_ok = match rule.fault {
                Fault::OutOfOrderEvents => false,
                Fault::BadEventQueueId => method == "GET" && path == events_path(),
                _ => true,
            };
            path_ok && kind_ok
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

fn events_path() -> &'static str {
    "/api/v1/events"
}

fn message_id(message: &Value) -> u64 {
    message.get("id").and_then(Value::as_u64).unwrap_or(0)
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

impl Shared {
    pub fn new(state: State, shutdown: watch::Receiver<bool>) -> Self {
        let (changed, _) = watch::channel(0);
        Self {
            state: Mutex::new(state),
            changed,
            shutdown,
        }
    }

    pub fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Wakes long-polling `GET /events` requests.
    pub fn notify(&self) {
        self.changed.send_modify(|v| *v += 1);
    }

    pub async fn handle(&self, req: &Request) -> Outcome {
        let fault = {
            let mut st = self.lock();
            st.requests += 1;
            st.take_fault(&req.method, &req.path)
        };
        match fault {
            Some(Fault::DropConnection) => return Outcome::Drop,
            Some(Fault::Status(status)) => {
                return Outcome::Respond(error_json(status, "MOCK_FAULT", "injected fault"));
            }
            Some(Fault::RateLimit { retry_after_secs }) => {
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
                return Outcome::Respond(resp);
            }
            Some(Fault::Delay(delay)) => {
                let mut shutdown = self.shutdown.clone();
                tokio::select! {
                    () = tokio::time::sleep(delay) => {}
                    _ = shutdown.changed() => return Outcome::Drop,
                }
            }
            Some(Fault::BadEventQueueId) => {
                let queue_id = req.param("queue_id").unwrap_or_default();
                return Outcome::Respond(bad_queue(&queue_id));
            }
            Some(Fault::OutOfOrderEvents) | None => {}
        }
        self.route(req).await
    }

    async fn route(&self, req: &Request) -> Outcome {
        let path = req.path.as_str();
        let method = req.method.as_str();
        let resp = match (method, path) {
            ("GET", "/api/v1/server_settings") => self.server_settings(),
            ("POST", "/api/v1/fetch_api_key") => self.fetch_api_key(req),
            ("GET", "/api/v1/events") => return self.get_events(req).await,
            (_, p) if p.starts_with("/user_uploads/") || p.starts_with("/user_avatars/") => {
                if method == "GET" {
                    self.download(req)
                } else {
                    error_json(405, "BAD_REQUEST", "Method not allowed")
                }
            }
            _ if path.starts_with(API) => {
                if !self.is_authorized(req) {
                    return Outcome::Respond(unauthorized());
                }
                match (method, path) {
                    ("POST", "/api/v1/register") => self.register(),
                    ("DELETE", "/api/v1/events") => self.delete_queue(req),
                    ("GET", "/api/v1/messages") => self.get_messages(req),
                    ("POST", "/api/v1/messages") => self.send_message(req),
                    ("POST", "/api/v1/messages/flags") => self.update_flags(req),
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
        }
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
        let mut body = st.config.fixtures.register.clone().unwrap_or_else(|| {
            fixtures::canned_register(st.config.feature_level, &st.config.version)
        });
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
        let dont_block = req.param("dont_block").as_deref() == Some("true");
        let mut changes = self.changed.subscribe();
        let mut shutdown = self.shutdown.clone();
        let deadline = Instant::now() + self.lock().config.poll_wait;
        loop {
            {
                let mut st = self.lock();
                let pending = match st.queues.get_mut(&queue_id) {
                    Some(queue) if !queue.expired => {
                        queue.events.retain(|e| event_id(e) > last_event_id);
                        queue.events.clone()
                    }
                    _ => return Outcome::Respond(bad_queue(&queue_id)),
                };
                if !pending.is_empty() {
                    let mut events = pending;
                    if st.take_reorder() {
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

    fn get_messages(&self, req: &Request) -> Response {
        let num = |name: &str| -> usize {
            req.param(name)
                .and_then(|v| v.parse().ok())
                .unwrap_or_default()
        };
        let (num_before, num_after) = (num("num_before"), num("num_after"));
        let include_anchor = req.param("include_anchor").as_deref() != Some("false");
        let narrow: Vec<Value> = req
            .param("narrow")
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        let anchor = req.param("anchor").unwrap_or_else(|| "newest".to_owned());
        let st = self.lock();
        let me = st.config.user_id;
        let matching: Vec<&Value> = st
            .messages
            .iter()
            .filter(|m| narrow.iter().all(|term| matches_term(m, term, me)))
            .collect();
        let pivot: Option<u64> = match anchor.as_str() {
            "oldest" => matching.first().map(|m| message_id(m)),
            "first_unread" => matching
                .iter()
                .find(|m| !has_flag(m, "read"))
                .map(|m| message_id(m)),
            "newest" => None,
            other => other.parse().ok(),
        };
        let pivot_id = pivot.unwrap_or(u64::MAX);
        let before: Vec<&Value> = matching
            .iter()
            .copied()
            .filter(|m| message_id(m) < pivot_id)
            .collect();
        let anchor_msg = pivot.and_then(|p| matching.iter().copied().find(|m| message_id(m) == p));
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
        let found_oldest = match (matching.first(), out.first()) {
            (None, _) => true,
            (Some(a), Some(b)) => message_id(a) == message_id(b),
            _ => false,
        };
        let found_newest = match (matching.last(), out.last()) {
            (None, _) => true,
            (Some(a), Some(b)) => message_id(a) == message_id(b),
            _ => false,
        };
        ok_json(json!({
            "messages": out,
            "found_anchor": anchor_msg.is_some(),
            "found_oldest": found_oldest,
            "found_newest": found_newest,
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
            if m.get("type").and_then(Value::as_str) == Some("private")
                || m.get("stream_id").and_then(Value::as_u64) != Some(stream_id)
            {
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

    fn send_message(&self, req: &Request) -> Response {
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
                let name = st
                    .messages
                    .iter()
                    .find(|m| m.get("stream_id").and_then(Value::as_u64) == Some(stream_id))
                    .and_then(|m| m.get("display_recipient").and_then(Value::as_str))
                    .map_or_else(|| format!("channel-{stream_id}"), str::to_owned);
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
        st.next_message_id += 1;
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
        let mut st = self.lock();
        let mut changed = Vec::new();
        for message in st.messages.iter_mut() {
            if !ids.contains(&message_id(message)) {
                continue;
            }
            let Some(flags) = message.get_mut("flags").and_then(Value::as_array_mut) else {
                continue;
            };
            let present = flags.iter().any(|f| f.as_str() == Some(flag.as_str()));
            if op == "add" && !present {
                flags.push(json!(flag));
            } else if op == "remove" && present {
                flags.retain(|f| f.as_str() != Some(flag.as_str()));
            }
            changed.push(message_id(message));
        }
        let event = json!({
            "type": "update_message_flags",
            "op": op,
            "flag": flag,
            "messages": changed,
            "all": false,
        });
        st.broadcast(&event);
        drop(st);
        self.notify();
        ok_json(json!({
            "messages": changed,
            "ignored_because_not_subscribed_channels": [],
        }))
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

/// The `{stream_id}` segment of `/api/v1/users/me/{stream_id}/topics`, unparsed.
fn topics_stream_id(path: &str) -> Option<&str> {
    path.strip_prefix("/api/v1/users/me/")?
        .strip_suffix("/topics")
        .filter(|id| !id.is_empty() && !id.contains('/'))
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

fn has_flag(message: &Value, flag: &str) -> bool {
    message
        .get("flags")
        .and_then(Value::as_array)
        .is_some_and(|f| f.iter().any(|v| v.as_str() == Some(flag)))
}

/// Applies one narrow term (`{"operator","operand","negated"}` or legacy `[op, operand]`).
/// Unknown operators match everything.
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
        _ => return true,
    };
    let is_private = message.get("type").and_then(Value::as_str) == Some("private");
    let hit = match operator {
        "channel" | "stream" => match &operand {
            Value::Number(n) => message.get("stream_id").and_then(Value::as_u64) == n.as_u64(),
            Value::String(s) => {
                !is_private
                    && (message.get("display_recipient").and_then(Value::as_str)
                        == Some(s.as_str())
                        || message.get("stream_id").and_then(Value::as_u64)
                            == s.parse::<u64>().ok())
            }
            _ => false,
        },
        "topic" | "subject" => operand.as_str().is_some_and(|t| {
            message
                .get("subject")
                .and_then(Value::as_str)
                .is_some_and(|s| s.eq_ignore_ascii_case(t))
        }),
        "dm" | "direct" | "pm-with" => {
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
            Some("mentioned") => has_flag(message, "mentioned"),
            _ => true,
        },
        "sender" => message.get("sender_id").and_then(Value::as_u64) == operand.as_u64(),
        _ => true,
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
