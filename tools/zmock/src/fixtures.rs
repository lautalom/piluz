//! Replay fixtures, canned state, and schema validation against `zapi` DTOs.

use std::fs;
use std::path::Path;

use serde_json::{Value, json};

use crate::MockError;

/// Pre-loaded server state. Every field is optional; missing pieces fall back to canned data.
#[derive(Debug, Clone, Default)]
pub struct Fixtures {
    /// Base object for `GET /server_settings`.
    pub server_settings: Option<Value>,
    /// Base object for `POST /register`.
    pub register: Option<Value>,
    /// Message objects served by `GET /messages`. `None` selects the canned messages.
    pub messages: Option<Vec<Value>>,
    /// Events queued into each new event queue. Any `id` in them is replaced.
    pub events: Vec<Value>,
    /// `(path under /user_uploads/, bytes)`.
    pub uploads: Vec<(String, Vec<u8>)>,
    /// Fields that replace the ones in the canned or recorded `POST /register` body.
    pub register_overrides: RegisterOverrides,
}

/// `POST /register` fields set by a test. `None` leaves the field as it is.
#[derive(Debug, Clone, Default)]
pub struct RegisterOverrides {
    /// Deactivated users.
    pub realm_non_active_users: Option<Vec<Value>>,
    /// System bots.
    pub cross_realm_bots: Option<Vec<Value>>,
    /// Channels the user left.
    pub unsubscribed: Option<Vec<Value>>,
    /// Channels the user can see but never joined. One without `"invite_only": true` can be
    /// subscribed to.
    pub never_subscribed: Option<Vec<Value>>,
    /// Custom emoji objects, active or deactivated, each with an `id`.
    pub realm_emoji: Option<Vec<Value>>,
}

impl RegisterOverrides {
    pub(crate) fn apply(&self, register: &mut Value) {
        for (key, list) in [
            ("realm_non_active_users", &self.realm_non_active_users),
            ("cross_realm_bots", &self.cross_realm_bots),
            ("unsubscribed", &self.unsubscribed),
            ("never_subscribed", &self.never_subscribed),
        ] {
            if let Some(list) = list {
                register[key] = json!(list);
            }
        }
        if let Some(emoji) = &self.realm_emoji {
            register["realm_emoji"] = emoji
                .iter()
                .filter_map(|e| Some((e.get("id")?.as_str()?.to_owned(), e.clone())))
                .collect();
        }
    }
}

impl Fixtures {
    /// Loads `server_settings.json`, `register.json`, `messages.json`, `messages_channel.json`,
    /// `events.json`, `events_sample.json` and the optional `uploads/` tree from `dir`.
    /// Missing files are skipped.
    pub fn load_dir(dir: &Path) -> Result<Self, MockError> {
        let mut fixtures = Self {
            server_settings: read_json(&dir.join("server_settings.json"))?,
            register: read_json(&dir.join("register.json"))?,
            ..Self::default()
        };
        let mut messages = Vec::new();
        let mut found_messages = false;
        for name in ["messages.json", "messages_channel.json"] {
            if let Some(value) = read_json(&dir.join(name))? {
                found_messages = true;
                messages.extend(unwrap_list(value, "messages", name)?);
            }
        }
        if found_messages {
            messages.sort_by_key(|m| m.get("id").and_then(Value::as_u64).unwrap_or(0));
            messages.dedup_by_key(|m| m.get("id").and_then(Value::as_u64));
            fixtures.messages = Some(messages);
        }
        for name in ["events.json", "events_sample.json"] {
            if let Some(value) = read_json(&dir.join(name))? {
                fixtures.events.extend(unwrap_list(value, "events", name)?);
            }
        }
        let uploads = dir.join("uploads");
        if uploads.is_dir() {
            collect_uploads(&uploads, &uploads, &mut fixtures.uploads)?;
        }
        Ok(fixtures)
    }
}

fn io_err(path: &Path, err: std::io::Error) -> MockError {
    MockError::Fixture(format!("{}: {}", path.display(), err.kind()))
}

fn read_json(path: &Path) -> Result<Option<Value>, MockError> {
    if !path.is_file() {
        return Ok(None);
    }
    let bytes = fs::read(path).map_err(|e| io_err(path, e))?;
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|e| MockError::Fixture(format!("{}: {}", path.display(), describe(&e))))
}

/// Fixture values can hold message text and emails, so only the position is reported.
pub(crate) fn describe(err: &serde_json::Error) -> String {
    format!(
        "{:?} at line {} column {}",
        err.classify(),
        err.line(),
        err.column()
    )
}

fn unwrap_list(value: Value, key: &str, file: &str) -> Result<Vec<Value>, MockError> {
    match value {
        Value::Array(items) => Ok(items),
        Value::Object(mut map) => match map.remove(key) {
            Some(Value::Array(items)) => Ok(items),
            _ => Err(MockError::Fixture(format!(
                "{file}: expected an array or an object with a {key:?} array"
            ))),
        },
        _ => Err(MockError::Fixture(format!("{file}: expected an array"))),
    }
}

fn collect_uploads(
    root: &Path,
    dir: &Path,
    out: &mut Vec<(String, Vec<u8>)>,
) -> Result<(), MockError> {
    for entry in fs::read_dir(dir).map_err(|e| io_err(dir, e))? {
        let path = entry.map_err(|e| io_err(dir, e))?.path();
        if path.is_dir() {
            collect_uploads(root, &path, out)?;
        } else if let Ok(rel) = path.strip_prefix(root) {
            let key = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            out.push((key, fs::read(&path).map_err(|e| io_err(&path, e))?));
        }
    }
    Ok(())
}

pub(crate) const SELF_USER_ID: u64 = 10;
pub(crate) const CANNED_CHANNEL_ID: u64 = 5;

pub(crate) fn canned_server_settings(feature_level: u32, version: &str, realm: &str) -> Value {
    json!({
        "result": "success",
        "msg": "",
        "zulip_feature_level": feature_level,
        "zulip_version": version,
        "realm_url": realm,
        "realm_name": "Piluz Mock",
        "require_email_format_usernames": true,
        "email_auth_enabled": true,
        "external_authentication_methods": []
    })
}

pub(crate) fn canned_register(feature_level: u32, version: &str) -> Value {
    json!({
        "result": "success",
        "msg": "",
        "queue_id": "",
        "last_event_id": -1,
        "zulip_feature_level": feature_level,
        "zulip_version": version,
        "event_queue_longpoll_timeout_seconds": 90,
        "realm_name": "Piluz Mock",
        "user_id": SELF_USER_ID,
        "max_file_upload_size_mib": 25,
        "realm_emoji": {
            "1": {"id": "1", "name": "zune_party", "source_url": "/user_avatars/2/emoji/images/1.png", "deactivated": false},
            "2": {"id": "2", "name": "retired", "source_url": "/user_avatars/2/emoji/images/2.png", "deactivated": true}
        },
        "subscriptions": [{"stream_id": CANNED_CHANNEL_ID, "name": "general", "is_muted": false, "pin_to_top": false, "color": "#76ce90"}],
        "unsubscribed": [],
        "never_subscribed": [],
        "user_topics": [],
        "starred_messages": [],
        "realm_users": [
            {"user_id": SELF_USER_ID, "full_name": "Mock User", "is_bot": false},
            {"user_id": 11, "full_name": "Mock Friend", "is_bot": false}
        ],
        "realm_non_active_users": [],
        "cross_realm_bots": [],
        "unread_msgs": {
            "count": 1,
            "pms": [],
            "streams": [{"stream_id": CANNED_CHANNEL_ID, "topic": "welcome", "unread_message_ids": [102]}],
            "huddles": [],
            "mentions": [],
            "old_unreads_missing": false
        }
    })
}

/// A channel message object as `GET /messages` returns it.
pub fn channel_message(id: u64, stream_id: u64, channel: &str, topic: &str, text: &str) -> Value {
    json!({
        "id": id,
        "sender_id": 11,
        "sender_full_name": "Mock Friend",
        "sender_email": "",
        "type": "stream",
        "stream_id": stream_id,
        "subject": topic,
        "display_recipient": channel,
        "content": format!("<p>{}</p>", escape_html(text)),
        "timestamp": 1_700_000_000 + id as i64,
        "flags": ["read"],
        "reactions": [],
        "submessages": []
    })
}

/// A Direct Message object between `sender_id` and the user IDs in `recipients`.
pub fn direct_message(id: u64, sender_id: u64, recipients: &[u64], text: &str) -> Value {
    let people: Vec<Value> = recipients
        .iter()
        .map(|uid| json!({"id": uid, "email": "", "full_name": format!("User {uid}")}))
        .collect();
    json!({
        "id": id,
        "sender_id": sender_id,
        "sender_full_name": format!("User {sender_id}"),
        "sender_email": "",
        "type": "private",
        "stream_id": null,
        "subject": "",
        "display_recipient": people,
        "content": format!("<p>{}</p>", escape_html(text)),
        "timestamp": 1_700_000_000 + id as i64,
        "flags": ["read"],
        "reactions": [],
        "submessages": []
    })
}

pub(crate) fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub(crate) fn canned_messages() -> Vec<Value> {
    let mut unread = channel_message(102, CANNED_CHANNEL_ID, "general", "welcome", "third");
    unread["flags"] = json!([]);
    vec![
        channel_message(100, CANNED_CHANNEL_ID, "general", "welcome", "first"),
        channel_message(101, CANNED_CHANNEL_ID, "general", "welcome", "second"),
        unread,
        direct_message(103, 11, &[SELF_USER_ID, 11], "hello"),
    ]
}

pub(crate) fn canned_events() -> Vec<Value> {
    Vec::new()
}

/// Deserializes each response into its `zapi` DTO. Returns one line per checked response.
pub(crate) fn validate(
    server_settings: &Value,
    register: &Value,
    messages: &[Value],
    events: &[Value],
) -> Result<Vec<String>, MockError> {
    let mut report = Vec::new();
    let settings: zapi::ServerSettings = from_value(server_settings, "server_settings")?;
    report.push(format!(
        "server_settings ok (feature level {})",
        settings.zulip_feature_level
    ));
    let reg: zapi::RegisterResponse = from_value(register, "register")?;
    report.push(format!(
        "register ok (feature level {})",
        reg.zulip_feature_level
    ));
    let resp: zapi::GetMessagesResponse = from_value(&json!({ "messages": messages }), "messages")?;
    report.push(format!("messages ok ({} messages)", resp.messages.len()));
    let numbered: Vec<Value> = events
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let mut e = e.clone();
            if let Some(obj) = e.as_object_mut() {
                obj.insert("id".to_owned(), json!(i));
            }
            e
        })
        .collect();
    let evs: zapi::EventsResponse = from_value(&json!({ "events": numbered }), "events")?;
    report.push(format!("events ok ({} events)", evs.events.len()));
    let key: zapi::ApiKeyResponse = from_value(
        &json!({"result": "success", "msg": "", "api_key": "k", "email": "e", "user_id": SELF_USER_ID}),
        "fetch_api_key",
    )?;
    report.push(format!("fetch_api_key ok (user {:?})", key.user_id));
    let sent: zapi::SendMessageResponse =
        from_value(&json!({"result": "success", "msg": "", "id": 1}), "send")?;
    report.push(format!("send_message ok (id {})", sent.id));
    Ok(report)
}

fn from_value<T: serde::de::DeserializeOwned>(value: &Value, what: &str) -> Result<T, MockError> {
    serde_json::from_value(value.clone())
        .map_err(|e| MockError::Schema(format!("{what}: {}", describe(&e))))
}
