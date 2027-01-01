//! Request and response types for the Zulip REST API (`/api/v1/`).
//!
//! Field names follow the server's JSON. Piluz requires feature level 277 (Zulip 9.0), so only
//! modern names are modelled: `channel`/`direct` message types, `dm` narrows, and `realm_url`.

use std::collections::BTreeMap;
use std::fmt;

use serde::de::{DeserializeOwned, Error as _};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use url::Url;

use crate::SecretString;

const REDACTED: &str = "[REDACTED]";

/// Longest event type written to the log.
const MAX_LOGGED_EVENT_TYPE_LEN: usize = 64;

/// `GET /api/v1/server_settings`. `Debug` says whether there is a `realm_icon` and leaves out its
/// URL.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerSettings {
    /// Missing on very old servers, which means 0.
    #[serde(default)]
    pub zulip_feature_level: u32,
    #[serde(default)]
    pub zulip_version: String,
    pub realm_url: Url,
    #[serde(default)]
    pub realm_name: String,
    #[serde(default)]
    pub require_email_format_usernames: bool,
    #[serde(default)]
    pub email_auth_enabled: bool,
    #[serde(default)]
    pub external_authentication_methods: Vec<ExternalAuthMethod>,
    /// The Organization's logo, as an absolute URL or one relative to `realm_url`. A Gravatar
    /// image when no logo was uploaded.
    #[serde(default, deserialize_with = "lenient")]
    pub realm_icon: Option<String>,
}

macro_rules! zapi_dbg_exhaustive {
    ($self:expr, $f:expr, $name:ident { $($field:ident $(=> $label:literal : $expr:expr)?),* $(,)? }) => {{
        let Self { $($field),* } = $self;
        let mut s = $f.debug_struct(stringify!($name));
        $(zapi_dbg_exhaustive!(@field s, $field $(=> $label : $expr)?);)*
        s.finish()
    }};
    (@field $s:expr, $field:ident) => {
        $s.field(stringify!($field), $field);
    };
    (@field $s:expr, $field:ident => $label:literal : $expr:expr) => {
        $s.field($label, &$expr);
    };
}

impl fmt::Debug for ServerSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        zapi_dbg_exhaustive!(self, f, ServerSettings {
            zulip_feature_level,
            zulip_version,
            realm_url => "realm_url": crate::secret::debug_url(realm_url),
            realm_name,
            require_email_format_usernames,
            email_auth_enabled,
            external_authentication_methods,
            realm_icon => "has_realm_icon": realm_icon.is_some(),
        })
    }
}

/// Reads an optional field, with `None` for `null` and for a value of the wrong type or range.
/// For fields that Piluz can do without, so that a bad one does not fail the whole response.
fn lenient<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    Ok(T::deserialize(Value::deserialize(deserializer)?).ok())
}

/// [`lenient`] for a field with a default in place of `None`.
fn lenient_or_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned + Default,
{
    lenient(deserializer).map(Option::unwrap_or_default)
}

/// Reads an object and keeps the entries whose values parse. `None` when it is not an object.
fn lenient_map<'de, D, T>(deserializer: D) -> Result<Option<BTreeMap<String, T>>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    let Value::Object(entries) = Value::deserialize(deserializer)? else {
        return Ok(None);
    };
    Ok(Some(
        entries
            .into_iter()
            .filter_map(|(key, value)| Some((key, T::deserialize(value).ok()?)))
            .collect(),
    ))
}

/// [`lenient_map`] with an empty map in place of `None`.
fn lenient_map_or_empty<'de, D, T>(deserializer: D) -> Result<BTreeMap<String, T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    lenient_map(deserializer).map(Option::unwrap_or_default)
}

/// One browser SSO option from `external_authentication_methods`. `Debug` omits the URLs.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalAuthMethod {
    pub name: String,
    pub display_name: String,
    #[serde(default)]
    pub display_icon: Option<String>,
    pub login_url: String,
    pub signup_url: String,
}

impl fmt::Debug for ExternalAuthMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        zapi_dbg_exhaustive!(self, f, ExternalAuthMethod {
            name,
            display_name,
            display_icon => "has_display_icon": display_icon.is_some(),
            login_url => "has_login_url": !login_url.is_empty(),
            signup_url => "has_signup_url": !signup_url.is_empty(),
        })
    }
}

/// `POST /api/v1/fetch_api_key` response. The server also returns the email, which is not
/// kept.
#[derive(Debug, Clone, Deserialize)]
pub struct ApiKeyResponse {
    pub api_key: SecretString,
    #[serde(default)]
    pub user_id: Option<u64>,
}

/// Capabilities sent with `POST /register`. Piluz handles every modern format, so all default
/// to `true`; older servers ignore unknown keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientCapabilities {
    pub notification_settings_null: bool,
    pub bulk_message_deletion: bool,
    pub user_avatar_url_field_optional: bool,
    pub stream_typing_notifications: bool,
    pub user_settings_object: bool,
    pub linkifier_url_template: bool,
    pub user_list_incomplete: bool,
    pub include_deactivated_groups: bool,
    pub archived_channels: bool,
    pub empty_topic_name: bool,
    pub simplified_presence_events: bool,
    pub individual_emoji_changes: bool,
}

impl Default for ClientCapabilities {
    fn default() -> Self {
        Self {
            notification_settings_null: true,
            bulk_message_deletion: true,
            user_avatar_url_field_optional: true,
            stream_typing_notifications: true,
            user_settings_object: true,
            linkifier_url_template: true,
            user_list_incomplete: true,
            include_deactivated_groups: true,
            archived_channels: true,
            empty_topic_name: true,
            simplified_presence_events: true,
            individual_emoji_changes: true,
        }
    }
}

/// `POST /api/v1/register` parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RegisterRequest {
    /// `None` subscribes to every event type.
    pub event_types: Option<Vec<String>>,
    pub fetch_event_types: Option<Vec<String>>,
    pub narrow: Vec<NarrowTerm>,
    pub client_capabilities: ClientCapabilities,
    pub apply_markdown: bool,
    pub client_gravatar: bool,
    pub slim_presence: bool,
    pub all_public_streams: bool,
    /// `"partial"` (FL 412), `true`, or `false`, sent as JSON.
    pub include_subscribers: Option<Value>,
    /// Seconds to keep an idle queue (FL 481).
    pub idle_queue_timeout: Option<u64>,
}

impl Default for RegisterRequest {
    fn default() -> Self {
        Self {
            event_types: None,
            fetch_event_types: None,
            narrow: Vec::new(),
            client_capabilities: ClientCapabilities::default(),
            apply_markdown: true,
            client_gravatar: true,
            slim_presence: true,
            all_public_streams: false,
            include_subscribers: None,
            idle_queue_timeout: None,
        }
    }
}

impl RegisterRequest {
    /// Registers only the initial state fields and live event types Piluz handles, and omits
    /// per-channel subscriber lists (which Piluz discards).
    pub fn piluz() -> Self {
        let owned = |names: &[&str]| Some(names.iter().map(|&s| s.to_owned()).collect());
        Self {
            event_types: owned(&[
                "message",
                "update_message",
                "delete_message",
                "reaction",
                "submessage",
                "update_message_flags",
                "user_topic",
                "subscription",
                "typing",
                "realm_emoji",
                "realm_user",
                "stream",
                "presence",
                "realm",
                "user_settings",
                "user_status",
                "restart",
            ]),
            fetch_event_types: owned(&[
                "message",
                "realm",
                "realm_user",
                "realm_emoji",
                "subscription",
                "user_topic",
                "user_settings",
                "user_status",
                "presence",
                "update_message_flags",
                "starred_messages",
                "recent_private_conversations",
            ]),
            include_subscribers: Some(Value::Bool(false)),
            ..Self::default()
        }
    }

    /// Form fields; structured values are JSON-encoded as the API expects.
    pub fn to_form(&self) -> Vec<(&'static str, String)> {
        let mut form = vec![
            ("narrow", json_string(&self.narrow)),
            (
                "client_capabilities",
                json_string(&self.client_capabilities),
            ),
            ("apply_markdown", self.apply_markdown.to_string()),
            ("client_gravatar", self.client_gravatar.to_string()),
            ("slim_presence", self.slim_presence.to_string()),
            ("all_public_streams", self.all_public_streams.to_string()),
        ];
        if let Some(types) = &self.event_types {
            form.push(("event_types", json_string(types)));
        }
        if let Some(types) = &self.fetch_event_types {
            form.push(("fetch_event_types", json_string(types)));
        }
        if let Some(subs) = &self.include_subscribers {
            form.push(("include_subscribers", subs.to_string()));
        }
        if let Some(secs) = self.idle_queue_timeout {
            form.push(("idle_queue_timeout", secs.to_string()));
        }
        form
    }
}

pub(crate) fn json_string<T: Serialize + ?Sized>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".to_owned())
}

fn default_longpoll_timeout() -> u64 {
    90
}

/// `POST /api/v1/register` response, limited to the fields Piluz reads. `Debug` prints how many
/// `presences` there are, without their keys: a server that ignores `slim_presence` keys them by
/// email. It leaves out the URL of the Organization's icon.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct RegisterResponse {
    #[serde(default)]
    pub queue_id: String,
    pub last_event_id: i64,
    #[serde(default)]
    pub zulip_feature_level: u32,
    #[serde(default)]
    pub zulip_version: Option<String>,
    /// Long-poll HTTP timeout. Present when `realm` state is fetched (FL 74); 90 s otherwise.
    #[serde(
        rename = "event_queue_longpoll_timeout_seconds",
        default = "default_longpoll_timeout"
    )]
    pub event_queue_longpoll_timeout_secs: u64,
    #[serde(default)]
    pub idle_queue_timeout_secs: Option<u64>,
    #[serde(default)]
    pub unread_msgs: Option<UnreadMsgsDto>,
    #[serde(default)]
    pub subscriptions: Option<Vec<SubscriptionDto>>,
    #[serde(default)]
    pub user_topics: Option<Vec<UserTopicDto>>,
    /// Channels the user left. Sent with the `subscription` event type.
    #[serde(default)]
    pub unsubscribed: Option<Vec<SubscriptionDto>>,
    /// Channels the user can see but never subscribed to.
    #[serde(default)]
    pub never_subscribed: Option<Vec<SubscriptionDto>>,
    /// Active users of the Organization.
    #[serde(default)]
    pub realm_users: Option<Vec<UserDto>>,
    /// Deactivated users.
    #[serde(default)]
    pub realm_non_active_users: Option<Vec<UserDto>>,
    /// System bots such as Notification Bot, which belong to no Organization.
    #[serde(default)]
    pub cross_realm_bots: Option<Vec<UserDto>>,
    #[serde(default)]
    pub realm_name: Option<String>,
    #[serde(default)]
    pub user_id: Option<u64>,
    #[serde(default)]
    pub max_file_upload_size_mib: Option<u64>,
    #[serde(default, deserialize_with = "lenient")]
    pub max_avatar_file_size_mib: Option<u64>,
    /// Requested with the `recent_private_conversations` event type. Absent or `null` when
    /// the server did not send it.
    #[serde(default)]
    pub recent_private_conversations: Option<Vec<RecentDmDto>>,
    /// How long a typing indicator lasts without a renewed `start` (FL 204).
    #[serde(default)]
    pub server_typing_started_expiry_period_milliseconds: Option<u64>,
    #[serde(default)]
    pub server_typing_stopped_wait_period_milliseconds: Option<u64>,
    #[serde(default)]
    pub server_typing_started_wait_period_milliseconds: Option<u64>,
    /// Custom emoji keyed by emoji ID, including deactivated ones.
    #[serde(default)]
    pub realm_emoji: Option<BTreeMap<String, RealmEmojiDto>>,
    #[serde(default)]
    pub realm_allow_message_editing: Option<bool>,
    /// How long after sending a user may delete their own message. `None` without a limit.
    #[serde(default, deserialize_with = "lenient")]
    pub realm_message_content_delete_limit_seconds: Option<u64>,
    /// IDs of every message the user starred. Sent with the `starred_messages` event type.
    #[serde(default)]
    pub starred_messages: Option<Vec<u64>>,
    /// How old a presence timestamp may be before the user counts as offline (FL 164).
    #[serde(default, deserialize_with = "lenient")]
    pub server_presence_offline_threshold_seconds: Option<u64>,
    /// How often clients should call `POST /users/me/presence` (FL 164).
    #[serde(default, deserialize_with = "lenient")]
    pub server_presence_ping_interval_seconds: Option<u64>,
    #[serde(default, deserialize_with = "lenient")]
    pub realm_presence_disabled: Option<bool>,
    /// Keyed by user ID as a decimal string. Sent with the `presence` event type. Entries that
    /// do not parse are left out.
    #[serde(default, deserialize_with = "lenient_map")]
    pub presences: Option<BTreeMap<String, UserPresenceDto>>,
    /// Where to continue with [`UpdatePresenceRequest::last_update_id`] (FL 263).
    #[serde(default, deserialize_with = "lenient")]
    pub presence_last_update_id: Option<i64>,
    /// The server's clock when it read `presences`, in seconds since the epoch.
    #[serde(default, deserialize_with = "lenient")]
    pub server_timestamp: Option<f64>,
    /// The Organization's logo, as an absolute URL or one relative to the Organization's.
    #[serde(default, deserialize_with = "lenient")]
    pub realm_icon_url: Option<String>,
    /// `U` for an uploaded logo, `G` for a Gravatar image.
    #[serde(default, deserialize_with = "lenient")]
    pub realm_icon_source: Option<String>,
    /// Only administrators may change profile pictures.
    #[serde(default, deserialize_with = "lenient")]
    pub realm_avatar_changes_disabled: Option<bool>,
    /// `"U"` for an uploaded avatar, `"G"` for Gravatar, `"J"` for Jdenticon.
    #[serde(default, deserialize_with = "lenient")]
    pub avatar_source: Option<String>,
    /// The user's own settings. Sent with the `user_settings` event type.
    #[serde(default, deserialize_with = "lenient")]
    pub user_settings: Option<UserSettingsDto>,
    /// The statuses users set, keyed by user ID as a decimal string. Users without one are left
    /// out, and so are entries that do not parse. Sent with the `user_status` event type.
    #[serde(default, deserialize_with = "lenient_map")]
    pub user_status: Option<BTreeMap<String, UserStatusDto>>,
}

/// The fields of `user_settings` in `/register` that Piluz reads.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserSettingsDto {
    /// `false` while the user hides their own presence, which Zulip calls invisible mode.
    #[serde(default, deserialize_with = "lenient")]
    pub presence_enabled: Option<bool>,
}

impl fmt::Debug for RegisterResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        zapi_dbg_exhaustive!(self, f, RegisterResponse {
            queue_id,
            last_event_id,
            zulip_feature_level,
            zulip_version,
            event_queue_longpoll_timeout_secs,
            idle_queue_timeout_secs,
            unread_msgs,
            subscriptions,
            user_topics,
            unsubscribed,
            never_subscribed,
            realm_users,
            realm_non_active_users,
            cross_realm_bots,
            realm_name,
            user_id,
            max_file_upload_size_mib,
            max_avatar_file_size_mib,
            recent_private_conversations,
            server_typing_started_expiry_period_milliseconds,
            server_typing_stopped_wait_period_milliseconds,
            server_typing_started_wait_period_milliseconds,
            realm_emoji,
            realm_allow_message_editing,
            realm_message_content_delete_limit_seconds,
            starred_messages,
            server_presence_offline_threshold_seconds,
            server_presence_ping_interval_seconds,
            realm_presence_disabled,
            presences => "presences_len": presences.as_ref().map(BTreeMap::len),
            presence_last_update_id,
            server_timestamp,
            realm_icon_url => "has_realm_icon": realm_icon_url.is_some(),
            realm_icon_source,
            realm_avatar_changes_disabled,
            avatar_source,
            user_settings,
            user_status => "user_status_len": user_status.as_ref().map(BTreeMap::len),
        })
    }
}

/// A user's status: a short text, an emoji, or both. A part that is not set is empty. Comes from
/// `user_status` in `/register` and in events, and [`UserStatusDto::to_form`] is the body of
/// `POST /users/me/status`. `Debug` prints the length of the text and whether there is an emoji.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserStatusDto {
    /// At most [`MAX_STATUS_TEXT_CHARS`] code points.
    #[serde(default, deserialize_with = "lenient_or_default")]
    pub status_text: String,
    #[serde(default, deserialize_with = "lenient_or_default")]
    pub emoji_name: String,
    #[serde(default, deserialize_with = "lenient_or_default")]
    pub emoji_code: String,
    /// `unicode_emoji`, `realm_emoji`, or `zulip_extra_emoji`.
    #[serde(default, deserialize_with = "lenient_or_default")]
    pub reaction_type: String,
}

/// The longest status text the server takes, in Unicode code points.
pub const MAX_STATUS_TEXT_CHARS: usize = 60;

impl UserStatusDto {
    /// Form fields that replace the whole status. The server clears a part sent as an empty string,
    /// but refuses an empty `emoji_code` or `reaction_type`, which it can look up by the name.
    pub fn to_form(&self) -> Vec<(&'static str, &str)> {
        let mut form = vec![
            ("status_text", self.status_text.as_str()),
            ("emoji_name", self.emoji_name.as_str()),
        ];
        if !self.emoji_name.is_empty() {
            let details = [
                ("emoji_code", self.emoji_code.as_str()),
                ("reaction_type", self.reaction_type.as_str()),
            ];
            form.extend(details.into_iter().filter(|(_, value)| !value.is_empty()));
        }
        form
    }
}

impl fmt::Debug for UserStatusDto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UserStatusDto")
            .field("status_text_len", &self.status_text.len())
            .field("has_emoji", &!self.emoji_name.is_empty())
            .finish_non_exhaustive()
    }
}

/// When a user was last seen, in seconds since the epoch, from `presences` in `/register`,
/// `POST /users/me/presence`, and `presence` events.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserPresenceDto {
    /// The last time one of the user's clients reported activity.
    #[serde(default)]
    pub active_timestamp: Option<i64>,
    /// The last time one of the user's clients was connected, idle or not.
    #[serde(default)]
    pub idle_timestamp: Option<i64>,
}

/// One custom emoji from `realm_emoji` in `/register`. `Debug` omits `source_url`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RealmEmojiDto {
    pub id: String,
    pub name: String,
    pub source_url: String,
    #[serde(default)]
    pub deactivated: bool,
}

impl fmt::Debug for RealmEmojiDto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        zapi_dbg_exhaustive!(self, f, RealmEmojiDto {
            id,
            name,
            source_url => "has_source_url": !source_url.is_empty(),
            deactivated,
        })
    }
}

/// One entry of `recent_private_conversations` from `/register`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentDmDto {
    /// The other participants, excluding the current user. Empty for a self-DM.
    #[serde(default)]
    pub user_ids: Vec<u64>,
    pub max_message_id: u64,
}

/// `unread_msgs` from `/register` (docs/ground-truth.md §2.6).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnreadMsgsDto {
    #[serde(default)]
    pub count: u64,
    #[serde(default)]
    pub pms: Vec<UnreadDmDto>,
    #[serde(default)]
    pub streams: Vec<UnreadChannelDto>,
    #[serde(default)]
    pub huddles: Vec<UnreadGroupDmDto>,
    #[serde(default)]
    pub mentions: Vec<u64>,
    #[serde(default)]
    pub old_unreads_missing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnreadDmDto {
    /// The user's own ID for self-DMs.
    pub other_user_id: u64,
    pub unread_message_ids: Vec<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnreadChannelDto {
    pub stream_id: u64,
    pub topic: String,
    pub unread_message_ids: Vec<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnreadGroupDmDto {
    /// User IDs sorted numerically and comma-joined, including the current user.
    pub user_ids_string: String,
    pub unread_message_ids: Vec<u64>,
}

/// A Channel as the server describes it. `Debug` prints the length of the description.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscriptionDto {
    pub stream_id: u64,
    pub name: String,
    #[serde(default)]
    pub is_muted: bool,
    #[serde(default)]
    pub pin_to_top: bool,
    #[serde(default)]
    pub color: Option<String>,
    /// Sent because Piluz registers with the `archived_channels` client capability.
    #[serde(default)]
    pub is_archived: bool,
    /// The Markdown source, empty when nobody wrote one.
    #[serde(default, deserialize_with = "lenient_or_default")]
    pub description: String,
    /// Whether the Channel is private.
    #[serde(default, deserialize_with = "lenient_or_default")]
    pub invite_only: bool,
}

impl fmt::Debug for SubscriptionDto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SubscriptionDto")
            .field("stream_id", &self.stream_id)
            .field("name", &self.name)
            .field("is_muted", &self.is_muted)
            .field("pin_to_top", &self.pin_to_top)
            .field("color", &self.color)
            .field("is_archived", &self.is_archived)
            .field("description_len", &self.description.len())
            .field("invite_only", &self.invite_only)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserTopicDto {
    pub stream_id: u64,
    pub topic_name: String,
    #[serde(default)]
    pub last_updated: i64,
    /// 0 none, 1 muted, 2 unmuted, 3 followed.
    pub visibility_policy: u8,
}

/// A user from `realm_users`, `realm_non_active_users`, or `cross_realm_bots`. Email fields are
/// not modelled, and `Debug` leaves out the avatar URL.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserDto {
    pub user_id: u64,
    pub full_name: String,
    #[serde(default)]
    pub is_bot: bool,
    #[serde(default)]
    pub avatar_url: Option<String>,
}

impl fmt::Debug for UserDto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UserDto")
            .field("user_id", &self.user_id)
            .field("full_name", &self.full_name)
            .field("is_bot", &self.is_bot)
            .field("has_avatar", &self.avatar_url.is_some())
            .finish()
    }
}

/// One narrow term, serialized in the `{operator, operand, negated}` form.
///
/// `Debug` prints numeric operands and the text operands of `channel`, `stream`, `topic`,
/// `is`, `has`, `in`, and `streams`. Any other text operand, such as a `search` query or a
/// `sender` email, prints as its length.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct NarrowTerm {
    pub operator: String,
    pub operand: Value,
    #[serde(default)]
    pub negated: bool,
}

impl NarrowTerm {
    pub fn new(operator: impl Into<String>, operand: impl Into<Value>) -> Self {
        Self {
            operator: operator.into(),
            operand: operand.into(),
            negated: false,
        }
    }

    pub fn channel(channel_id: u64) -> Self {
        Self::new("channel", channel_id)
    }

    pub fn topic(topic: impl Into<String>) -> Self {
        Self::new("topic", topic.into())
    }

    /// Direct Message narrow; omit the current user except for a self-DM.
    pub fn dm(user_ids: &[u64]) -> Self {
        Self::new("dm", user_ids.to_vec())
    }

    pub fn is(operand: impl Into<String>) -> Self {
        Self::new("is", operand.into())
    }

    pub fn has(operand: impl Into<String>) -> Self {
        Self::new("has", operand.into())
    }

    pub fn sender_id(user_id: u64) -> Self {
        Self::new("sender", user_id)
    }

    pub fn sender_email(email: impl Into<String>) -> Self {
        Self::new("sender", email.into())
    }

    /// Full-text search over message content and Topic names.
    pub fn search(query: impl Into<String>) -> Self {
        Self::new("search", query.into())
    }

    /// A Channel named rather than identified by ID.
    pub fn channel_name(name: impl Into<String>) -> Self {
        Self::new("channel", name.into())
    }

    /// The same term with `negated` set.
    pub fn negated(mut self) -> Self {
        self.negated = true;
        self
    }

    /// Whether `Debug` may print this term's text operand.
    fn operand_is_loggable(&self) -> bool {
        match &self.operand {
            Value::String(_) => matches!(
                self.operator.as_str(),
                "channel" | "stream" | "topic" | "is" | "has" | "in" | "streams"
            ),
            Value::Array(items) => items.iter().all(Value::is_number),
            Value::Null | Value::Bool(_) | Value::Number(_) => true,
            Value::Object(_) => false,
        }
    }
}

impl fmt::Debug for NarrowTerm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut d = f.debug_struct("NarrowTerm");
        d.field("operator", &self.operator);
        if self.operand_is_loggable() {
            d.field("operand", &self.operand);
        } else {
            let len = match &self.operand {
                Value::String(s) => s.len(),
                other => other.to_string().len(),
            };
            d.field("operand_len", &len);
        }
        d.field("negated", &self.negated).finish()
    }
}

/// `anchor` for `GET /messages`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Anchor {
    Newest,
    Oldest,
    FirstUnread,
    Message(u64),
}

impl Anchor {
    pub fn as_param(&self) -> String {
        match self {
            Anchor::Newest => "newest".to_owned(),
            Anchor::Oldest => "oldest".to_owned(),
            Anchor::FirstUnread => "first_unread".to_owned(),
            Anchor::Message(id) => id.to_string(),
        }
    }
}

/// `GET /api/v1/messages` parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GetMessagesQuery {
    pub anchor: Anchor,
    pub include_anchor: bool,
    pub num_before: u32,
    pub num_after: u32,
    pub narrow: Vec<NarrowTerm>,
    pub apply_markdown: bool,
    pub client_gravatar: bool,
    /// Only sent to servers at FL 334 or later.
    pub allow_empty_topic_name: bool,
}

impl GetMessagesQuery {
    pub fn newest(narrow: Vec<NarrowTerm>, num_before: u32) -> Self {
        Self {
            anchor: Anchor::Newest,
            include_anchor: true,
            num_before,
            num_after: 0,
            narrow,
            apply_markdown: true,
            client_gravatar: true,
            allow_empty_topic_name: false,
        }
    }

    pub fn to_query(&self) -> Vec<(&'static str, String)> {
        let mut q = vec![
            ("anchor", self.anchor.as_param()),
            ("include_anchor", self.include_anchor.to_string()),
            ("num_before", self.num_before.to_string()),
            ("num_after", self.num_after.to_string()),
            ("narrow", json_string(&self.narrow)),
            ("apply_markdown", self.apply_markdown.to_string()),
            ("client_gravatar", self.client_gravatar.to_string()),
        ];
        if self.allow_empty_topic_name {
            q.push(("allow_empty_topic_name", "true".to_owned()));
        }
        q
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GetMessagesResponse {
    pub messages: Vec<MessageDto>,
    #[serde(default)]
    pub found_anchor: bool,
    #[serde(default)]
    pub found_oldest: bool,
    #[serde(default)]
    pub found_newest: bool,
}

/// `display_recipient`: a channel name, or the Direct Message participants.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum DisplayRecipient {
    Channel(String),
    Users(Vec<RecipientUser>),
}

impl fmt::Debug for DisplayRecipient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DisplayRecipient::Channel(name) => f.debug_tuple("Channel").field(name).finish(),
            DisplayRecipient::Users(users) => {
                let ids: Vec<u64> = users.iter().map(|u| u.id).collect();
                f.debug_tuple("Users").field(&ids).finish()
            }
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecipientUser {
    pub id: u64,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub full_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReactionDto {
    pub emoji_name: String,
    pub emoji_code: String,
    pub reaction_type: String,
    pub user_id: u64,
}

/// A poll or todo widget event attached to a message. `Debug` omits `content`, which holds
/// question, option, and task text.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmessageDto {
    pub id: u64,
    pub message_id: u64,
    pub sender_id: u64,
    pub msg_type: String,
    /// JSON string; tolerated when malformed.
    pub content: String,
}

impl SubmessageDto {
    /// Parses `content` as JSON into `T`. Returns `None` when it is malformed or does not
    /// match `T`; the parse error is dropped because it can quote widget text.
    pub fn parse_content<T: DeserializeOwned>(&self) -> Option<T> {
        serde_json::from_str(&self.content).ok()
    }
}

impl fmt::Debug for SubmessageDto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SubmessageDto")
            .field("id", &self.id)
            .field("message_id", &self.message_id)
            .field("sender_id", &self.sender_id)
            .field("msg_type", &self.msg_type)
            .field("content", &REDACTED)
            .field("content_len", &self.content.len())
            .finish()
    }
}

/// One Topic from `GET /users/me/{stream_id}/topics`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelTopicDto {
    pub name: String,
    pub max_id: u64,
}

/// `GET /api/v1/users/me/{stream_id}/topics` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelTopicsResponse {
    pub topics: Vec<ChannelTopicDto>,
}

/// A message as returned by `GET /messages` and `message` events. `Debug` omits the body,
/// sender email, and names.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct MessageDto {
    pub id: u64,
    pub sender_id: u64,
    #[serde(default)]
    pub sender_full_name: String,
    #[serde(default)]
    pub sender_email: String,
    /// `"stream"` or `"private"` in message objects, even on current servers.
    #[serde(rename = "type")]
    pub message_type: String,
    #[serde(default)]
    pub stream_id: Option<u64>,
    /// The Topic name (`subject` on the wire). Empty for Direct Messages.
    #[serde(default)]
    pub subject: String,
    pub display_recipient: DisplayRecipient,
    /// Rendered HTML when `apply_markdown` is set.
    #[serde(default)]
    pub content: String,
    pub timestamp: i64,
    #[serde(default)]
    pub flags: Vec<String>,
    #[serde(default)]
    pub reactions: Vec<ReactionDto>,
    #[serde(default)]
    pub submessages: Vec<SubmessageDto>,
    #[serde(default)]
    pub last_edit_timestamp: Option<i64>,
    #[serde(default)]
    pub avatar_url: Option<String>,
}

impl MessageDto {
    pub fn is_channel_message(&self) -> bool {
        self.message_type == "stream" || self.message_type == "channel"
    }
}

impl fmt::Debug for MessageDto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MessageDto")
            .field("id", &self.id)
            .field("sender_id", &self.sender_id)
            .field("message_type", &self.message_type)
            .field("stream_id", &self.stream_id)
            .field("content_len", &self.content.len())
            .field("timestamp", &self.timestamp)
            .field("flags", &self.flags)
            .finish_non_exhaustive()
    }
}

/// Where a new message goes. `Debug` omits the Topic and the recipients.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MessageDestination {
    Channel { channel_id: u64, topic: String },
    Direct { user_ids: Vec<u64> },
}

impl fmt::Debug for MessageDestination {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Channel {
                channel_id,
                topic: _,
            } => f
                .debug_struct("Channel")
                .field("channel_id", channel_id)
                .finish_non_exhaustive(),
            Self::Direct { user_ids } => f
                .debug_struct("Direct")
                .field("users", &user_ids.len())
                .finish(),
        }
    }
}

/// `POST /api/v1/messages`. `Debug` omits the content.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendMessageRequest {
    pub to: MessageDestination,
    pub content: String,
    pub queue_id: Option<String>,
    pub local_id: Option<String>,
    pub read_by_sender: Option<bool>,
    /// A version 4 UUID, sent in the `Idempotency-Key` header and never in the form. Servers from
    /// [`IDEMPOTENCY_KEY_FEATURE_LEVEL`](crate::IDEMPOTENCY_KEY_FEATURE_LEVEL) on answer a repeated
    /// key with the first answer; older ones ignore it.
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

impl SendMessageRequest {
    pub fn to_form(&self) -> Vec<(&'static str, String)> {
        let mut form = match &self.to {
            MessageDestination::Channel { channel_id, topic } => vec![
                ("type", "channel".to_owned()),
                ("to", channel_id.to_string()),
                ("topic", topic.clone()),
            ],
            MessageDestination::Direct { user_ids } => {
                vec![("type", "direct".to_owned()), ("to", json_string(user_ids))]
            }
        };
        form.push(("content", self.content.clone()));
        if let (Some(queue_id), Some(local_id)) = (&self.queue_id, &self.local_id) {
            form.push(("queue_id", queue_id.clone()));
            form.push(("local_id", local_id.clone()));
        }
        if let Some(read) = self.read_by_sender {
            form.push(("read_by_sender", read.to_string()));
        }
        form
    }
}

impl fmt::Debug for SendMessageRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SendMessageRequest")
            .field("to", &self.to)
            .field("content_len", &self.content.len())
            .field("has_local_id", &self.local_id.is_some())
            .field("has_idempotency_key", &self.idempotency_key.is_some())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendMessageResponse {
    pub id: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PropagateMode {
    ChangeOne,
    ChangeLater,
    ChangeAll,
}

/// `PATCH /api/v1/messages/{message_id}`. `Debug` omits the content.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateMessageRequest {
    pub content: Option<String>,
    pub topic: Option<String>,
    pub stream_id: Option<u64>,
    pub propagate_mode: Option<PropagateMode>,
    pub send_notification_to_old_thread: Option<bool>,
    pub send_notification_to_new_thread: Option<bool>,
    /// FL 379.
    pub prev_content_sha256: Option<String>,
}

impl UpdateMessageRequest {
    pub fn to_form(&self) -> Vec<(&'static str, String)> {
        let mut form = Vec::new();
        if let Some(v) = &self.content {
            form.push(("content", v.clone()));
        }
        if let Some(v) = &self.topic {
            form.push(("topic", v.clone()));
        }
        if let Some(v) = self.stream_id {
            form.push(("stream_id", v.to_string()));
        }
        if let Some(v) = self.propagate_mode {
            form.push((
                "propagate_mode",
                json_string(&v).trim_matches('"').to_owned(),
            ));
        }
        if let Some(v) = self.send_notification_to_old_thread {
            form.push(("send_notification_to_old_thread", v.to_string()));
        }
        if let Some(v) = self.send_notification_to_new_thread {
            form.push(("send_notification_to_new_thread", v.to_string()));
        }
        if let Some(v) = &self.prev_content_sha256 {
            form.push(("prev_content_sha256", v.clone()));
        }
        form
    }
}

impl fmt::Debug for UpdateMessageRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UpdateMessageRequest")
            .field("has_content", &self.content.is_some())
            .field("stream_id", &self.stream_id)
            .field("propagate_mode", &self.propagate_mode)
            .finish_non_exhaustive()
    }
}

/// An emoji reaction to add or remove.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReactionRequest {
    pub emoji_name: String,
    pub emoji_code: Option<String>,
    pub reaction_type: Option<String>,
}

impl ReactionRequest {
    pub fn to_form(&self) -> Vec<(&'static str, String)> {
        let mut form = vec![("emoji_name", self.emoji_name.clone())];
        if let Some(code) = &self.emoji_code {
            form.push(("emoji_code", code.clone()));
        }
        if let Some(kind) = &self.reaction_type {
            form.push(("reaction_type", kind.clone()));
        }
        form
    }
}

/// `POST /api/v1/user_uploads` response. `Debug` omits the URL and filename.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadResponse {
    pub url: String,
    #[serde(default)]
    pub filename: Option<String>,
}

impl fmt::Debug for UploadResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UploadResponse")
            .field("url_len", &self.url.len())
            .field("has_filename", &self.filename.is_some())
            .finish()
    }
}

/// `POST` and `DELETE /api/v1/users/me/avatar` response. `Debug` omits the URL.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvatarResponse {
    /// The user's profile picture from now on, usually relative to the Organization URL. After a
    /// `DELETE` it is the generated one, a Gravatar image on most servers.
    #[serde(default)]
    pub avatar_url: Option<String>,
}

impl fmt::Debug for AvatarResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AvatarResponse")
            .field("has_avatar", &self.avatar_url.is_some())
            .finish()
    }
}

/// `GET /api/v1/messages/{message_id}`, limited to the Markdown source. `Debug` prints its
/// length only.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawMessageResponse {
    pub raw_content: String,
    #[serde(default, deserialize_with = "lenient")]
    pub message: Option<RawMessageDetails>,
}

/// The fields of `message` in [`RawMessageResponse`] that Piluz reads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawMessageDetails {
    /// When the message was sent, in seconds since the epoch.
    #[serde(default, deserialize_with = "lenient")]
    pub timestamp: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    pub sender_id: Option<u64>,
    /// `None` for a Direct Message.
    #[serde(default, deserialize_with = "lenient")]
    pub stream_id: Option<u64>,
}

/// `GET /api/v1/messages/{message_id}`, limited to the message object.
#[derive(Debug, Clone, Deserialize)]
pub struct SingleMessageResponse {
    pub message: MessageDto,
}

impl fmt::Debug for RawMessageResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RawMessageResponse")
            .field("raw_content_len", &self.raw_content.len())
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlagOp {
    Add,
    Remove,
}

impl FlagOp {
    pub fn as_str(&self) -> &'static str {
        match self {
            FlagOp::Add => "add",
            FlagOp::Remove => "remove",
        }
    }
}

/// `POST /api/v1/messages/flags/narrow` (FL 155).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlagsForNarrowRequest {
    pub anchor: Anchor,
    pub include_anchor: bool,
    pub num_before: u32,
    pub num_after: u32,
    pub narrow: Vec<NarrowTerm>,
    pub op: FlagOp,
    pub flag: String,
}

impl FlagsForNarrowRequest {
    pub fn to_form(&self) -> Vec<(&'static str, String)> {
        vec![
            ("anchor", self.anchor.as_param()),
            ("include_anchor", self.include_anchor.to_string()),
            ("num_before", self.num_before.to_string()),
            ("num_after", self.num_after.to_string()),
            ("narrow", json_string(&self.narrow)),
            ("op", self.op.as_str().to_owned()),
            ("flag", self.flag.clone()),
        ]
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlagsForNarrowResponse {
    pub processed_count: u64,
    pub updated_count: u64,
    #[serde(default)]
    pub first_processed_id: Option<u64>,
    #[serde(default)]
    pub last_processed_id: Option<u64>,
    #[serde(default)]
    pub found_oldest: bool,
    #[serde(default)]
    pub found_newest: bool,
}

/// `POST /api/v1/typing`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypingRequest {
    pub op: TypingOp,
    pub to: MessageDestination,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TypingOp {
    Start,
    Stop,
}

impl TypingRequest {
    pub fn to_form(&self) -> Vec<(&'static str, String)> {
        let op = match self.op {
            TypingOp::Start => "start",
            TypingOp::Stop => "stop",
        };
        match &self.to {
            MessageDestination::Channel { channel_id, topic } => vec![
                ("op", op.to_owned()),
                ("type", "channel".to_owned()),
                ("stream_id", channel_id.to_string()),
                ("topic", topic.clone()),
            ],
            MessageDestination::Direct { user_ids } => vec![
                ("op", op.to_owned()),
                ("type", "direct".to_owned()),
                ("to", json_string(user_ids)),
            ],
        }
    }
}

/// What a client reports about its own user with `POST /api/v1/users/me/presence`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresenceStatusParam {
    Active,
    Idle,
}

impl PresenceStatusParam {
    pub fn as_str(&self) -> &'static str {
        match self {
            PresenceStatusParam::Active => "active",
            PresenceStatusParam::Idle => "idle",
        }
    }
}

/// `POST /api/v1/users/me/presence`: reports the user's own status and asks for everyone else's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpdatePresenceRequest {
    pub status: PresenceStatusParam,
    /// Report only, and get no `presences` back.
    pub ping_only: bool,
    /// Whether the user interacted with this client since the last report.
    pub new_user_input: bool,
    /// The `presence_last_update_id` of the previous answer, which limits this one to what changed
    /// since. `-1` asks for everything (FL 263).
    pub last_update_id: Option<i64>,
    /// Leaves out users not seen for this many days (FL 288).
    pub history_limit_days: Option<u32>,
}

impl UpdatePresenceRequest {
    /// Form fields. `slim_presence` is always set, so the answer is keyed by user ID and not by
    /// email.
    pub fn to_form(&self) -> Vec<(&'static str, String)> {
        let mut form = vec![
            ("status", self.status.as_str().to_owned()),
            ("ping_only", self.ping_only.to_string()),
            ("new_user_input", self.new_user_input.to_string()),
            ("slim_presence", "true".to_owned()),
        ];
        if let Some(id) = self.last_update_id {
            form.push(("last_update_id", id.to_string()));
        }
        if let Some(days) = self.history_limit_days {
            form.push(("history_limit_days", days.to_string()));
        }
        form
    }
}

/// `POST /api/v1/users/me/presence` response. `Debug` prints how many `presences` there are,
/// without their keys, which could be emails.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UpdatePresenceResponse {
    /// Keyed by user ID as a decimal string. Empty after a `ping_only` request. Entries that do
    /// not parse are left out.
    #[serde(default, deserialize_with = "lenient_map_or_empty")]
    pub presences: BTreeMap<String, UserPresenceDto>,
    #[serde(default, deserialize_with = "lenient")]
    pub presence_last_update_id: Option<i64>,
    /// The server's clock, in seconds since the epoch.
    #[serde(default, deserialize_with = "lenient")]
    pub server_timestamp: Option<f64>,
}

impl fmt::Debug for UpdatePresenceResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UpdatePresenceResponse")
            .field("presences_len", &self.presences.len())
            .field("presence_last_update_id", &self.presence_last_update_id)
            .field("server_timestamp", &self.server_timestamp)
            .finish()
    }
}

/// A user named in a `typing` event. The server also sends `email`, which serde drops during
/// deserialization so it never reaches memory or `Debug` output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypingUserDto {
    pub user_id: u64,
}

/// One entry of `message_details` in an `update_message_flags` event with `op: "remove"`.
///
/// `message_type` is `"stream"` or `"private"` on current servers; `"channel"` and `"direct"`
/// are accepted as synonyms by consumers. `user_ids` lists the other Direct Message
/// participants and is empty for a self-DM. `Debug` omits the Topic name.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlagMessageDetail {
    #[serde(rename = "type", default)]
    pub message_type: String,
    #[serde(default)]
    pub mentioned: bool,
    #[serde(default)]
    pub stream_id: Option<u64>,
    #[serde(default)]
    pub topic: Option<String>,
    #[serde(default)]
    pub user_ids: Vec<u64>,
}

impl fmt::Debug for FlagMessageDetail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FlagMessageDetail")
            .field("message_type", &self.message_type)
            .field("mentioned", &self.mentioned)
            .field("stream_id", &self.stream_id)
            .field("user_ids", &self.user_ids)
            .field("has_topic", &self.topic.is_some())
            .finish()
    }
}

/// `GET /api/v1/events` response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventsResponse {
    pub events: Vec<ZulipEventEnvelope>,
}

/// One event with its queue position.
///
/// Deserialization never fails on the event body: an event of a known type whose fields do not
/// match the model becomes [`ZulipEvent::Unknown`], so one odd event cannot stall the queue.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ZulipEventEnvelope {
    pub id: i64,
    #[serde(flatten)]
    pub event: ZulipEvent,
}

impl<'de> Deserialize<'de> for ZulipEventEnvelope {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut map = Map::<String, Value>::deserialize(deserializer)?;
        let id = map
            .remove("id")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| D::Error::missing_field("id"))?;
        let event_type = loggable_event_type(map.get("type").and_then(Value::as_str));
        let event = ZulipEvent::deserialize(Value::Object(map)).unwrap_or_else(|_| {
            // The serde error can quote field values, so only the type name is logged.
            tracing::warn!(event_id = id, event_type = %event_type, "event did not match its schema");
            ZulipEvent::Unknown
        });
        Ok(Self { id, event })
    }
}

/// A server-sent event type reduced to what a log line may hold: ASCII letters, digits, `_`, and
/// `-`, at most 64 of them. Real event types are all snake case, so only a forged one changes.
fn loggable_event_type(event_type: Option<&str>) -> String {
    event_type
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        .take(MAX_LOGGED_EVENT_TYPE_LEN)
        .collect()
}

/// Generic body for event types Piluz does not model field by field yet.
///
/// [`RawEvent::parse_realm_user`], [`RawEvent::parse_stream`], [`RawEvent::parse_presence`],
/// [`RawEvent::parse_realm_icon`], [`RawEvent::parse_realm_avatar_changes_disabled`],
/// [`RawEvent::parse_user_settings_presence_enabled`], and [`RawEvent::parse_user_status`] read the
/// bodies of [`ZulipEvent::RealmUser`], [`ZulipEvent::Stream`], [`ZulipEvent::Presence`],
/// [`ZulipEvent::Realm`], [`ZulipEvent::UserSettings`], and [`ZulipEvent::UserStatus`].
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RawEvent {
    #[serde(default)]
    pub op: Option<String>,
    #[serde(flatten)]
    pub fields: Map<String, Value>,
}

/// Prints `op` and the number of fields. The field values can hold emails and message text.
impl fmt::Debug for RawEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RawEvent")
            .field("op", &self.op)
            .field("field_count", &self.fields.len())
            .finish()
    }
}

/// The body of a `realm_user` event, from [`RawEvent::parse_realm_user`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RealmUserEvent {
    /// A new user, or one the current user has just gained access to.
    Add(UserDto),
    Update(RealmUserUpdate),
    /// The user is gone from the current user's view. Servers send this when a guest loses
    /// access to someone. A deactivation is an `Update` with `is_active: Some(false)`.
    Remove {
        user_id: u64,
    },
}

/// Changed fields of one user. `None` means the event does not mention the field. `Debug` leaves
/// out the avatar URL.
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct RealmUserUpdate {
    pub user_id: u64,
    #[serde(default)]
    pub full_name: Option<String>,
    /// `Some(None)` when the server sent `null`, which means the client computes a Gravatar URL.
    #[serde(default, deserialize_with = "present")]
    pub avatar_url: Option<Option<String>>,
    /// `"U"` for an uploaded avatar, `"G"` for Gravatar, `"J"` for Jdenticon.
    #[serde(default, deserialize_with = "lenient")]
    pub avatar_source: Option<String>,
    /// False for a deactivated user, true for a reactivated one.
    #[serde(default)]
    pub is_active: Option<bool>,
}

impl fmt::Debug for RealmUserUpdate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RealmUserUpdate")
            .field("user_id", &self.user_id)
            .field("full_name", &self.full_name)
            .field("has_avatar", &self.avatar_url.as_ref().map(Option::is_some))
            .field("avatar_source", &self.avatar_source)
            .field("is_active", &self.is_active)
            .finish()
    }
}

/// Wraps a field that is present, even when `null`, in `Some`.
fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// The body of a `stream` event, from [`RawEvent::parse_stream`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamEvent {
    /// Channels that are new or that the current user can now see. This does not subscribe the
    /// user; a `subscription` event does.
    Create(Vec<SubscriptionDto>),
    Update {
        stream_id: u64,
        change: StreamChange,
    },
    /// IDs of Channels that were deleted or that the current user can no longer see.
    Delete(Vec<u64>),
}

/// The property changed by a `stream` event with `op: "update"`. `Debug` prints the length of a
/// description.
#[derive(Clone, PartialEq, Eq)]
pub enum StreamChange {
    /// The new name.
    Name(String),
    Archived(bool),
    /// The new Markdown source of the description.
    Description(String),
    /// Whether the Channel is now private.
    InviteOnly(bool),
    /// A property Piluz does not show, such as the message retention.
    Other,
}

impl fmt::Debug for StreamChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Name(name) => f.debug_tuple("Name").field(name).finish(),
            Self::Archived(archived) => f.debug_tuple("Archived").field(archived).finish(),
            Self::Description(text) => f
                .debug_struct("Description")
                .field("description_len", &text.len())
                .finish(),
            Self::InviteOnly(private) => f.debug_tuple("InviteOnly").field(private).finish(),
            Self::Other => f.write_str("Other"),
        }
    }
}

/// The Organization's new icon, from [`RawEvent::parse_realm_icon`]. `Debug` leaves out the URL.
#[derive(Clone, PartialEq, Eq)]
pub struct RealmIconUpdate {
    pub icon_url: String,
    /// `U` for an uploaded logo, `G` for a Gravatar image. Empty when the server left it out.
    pub icon_source: String,
}

impl fmt::Debug for RealmIconUpdate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RealmIconUpdate")
            .field("icon_source", &self.icon_source)
            .field("has_url", &!self.icon_url.is_empty())
            .finish()
    }
}

/// The body of a `presence` event, from [`RawEvent::parse_presence`].
#[derive(Clone, PartialEq)]
pub struct PresenceEvent {
    /// The server's clock, in seconds since the epoch. Not every server sends it.
    pub server_timestamp: Option<f64>,
    /// Users by ID with when they were last seen.
    pub entries: Vec<(u64, UserPresenceDto)>,
}

impl fmt::Debug for PresenceEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let entries: Vec<(u64, Option<i64>, Option<i64>)> = self
            .entries
            .iter()
            .map(|(id, p)| (*id, p.active_timestamp, p.idle_timestamp))
            .collect();
        f.debug_struct("PresenceEvent")
            .field("server_timestamp", &self.server_timestamp)
            .field("entries", &entries)
            .finish()
    }
}

/// One client's report in a `presence` event from a server below FL 419.
#[derive(Deserialize)]
struct ClientPresence {
    status: String,
    timestamp: i64,
}

impl RawEvent {
    /// Reads this as the body of a `presence` event, in either form Zulip sends:
    ///
    /// - `presences`, keyed by user ID, from FL 419 on to clients with the
    ///   `simplified_presence_events` capability. Keys that are not user IDs, such as emails, are
    ///   skipped.
    /// - `user_id` with a `presence` object keyed by client name, from older servers to clients
    ///   that set `slim_presence`. The newest `active` report gives `active_timestamp`, and the
    ///   newest `active` or `idle` one gives `idle_timestamp`.
    ///
    /// Entries that do not match are skipped. `None` when the event has neither form.
    pub fn parse_presence(&self) -> Option<PresenceEvent> {
        let object = |key: &str| self.fields.get(key).and_then(Value::as_object);
        let entries = if let Some(presences) = object("presences") {
            presences
                .iter()
                .filter_map(|(id, p)| {
                    Some((id.parse().ok()?, UserPresenceDto::deserialize(p).ok()?))
                })
                .collect()
        } else {
            let user_id = self.fields.get("user_id")?.as_u64()?;
            let mut seen = UserPresenceDto::default();
            for client in object("presence")?.values() {
                let Ok(client) = ClientPresence::deserialize(client) else {
                    continue;
                };
                let timestamp = Some(client.timestamp);
                match client.status.as_str() {
                    "active" => {
                        seen.active_timestamp = seen.active_timestamp.max(timestamp);
                        seen.idle_timestamp = seen.idle_timestamp.max(timestamp);
                    }
                    "idle" => seen.idle_timestamp = seen.idle_timestamp.max(timestamp),
                    _ => {}
                }
            }
            vec![(user_id, seen)]
        };
        Some(PresenceEvent {
            server_timestamp: self.fields.get("server_timestamp").and_then(Value::as_f64),
            entries,
        })
    }

    /// Reads this as the body of a `realm_user` event. `None` for an unknown `op` or a `person`
    /// that does not match.
    pub fn parse_realm_user(&self) -> Option<RealmUserEvent> {
        let person = self.fields.get("person")?;
        match self.op.as_deref()? {
            "add" => UserDto::deserialize(person).ok().map(RealmUserEvent::Add),
            "update" => RealmUserUpdate::deserialize(person)
                .ok()
                .map(RealmUserEvent::Update),
            "remove" => Some(RealmUserEvent::Remove {
                user_id: person.get("user_id")?.as_u64()?,
            }),
            _ => None,
        }
    }

    /// Reads this as the body of a `realm` event that changes the Organization's icon. `None` for
    /// every other `realm` event and when there is no `icon_url`.
    pub fn parse_realm_icon(&self) -> Option<RealmIconUpdate> {
        let is_icon = self.op.as_deref() == Some("update_dict")
            && self.fields.get("property").and_then(Value::as_str) == Some("icon");
        let data = self.fields.get("data").filter(|_| is_icon)?;
        let text = |key: &str| data.get(key).and_then(Value::as_str).map(str::to_owned);
        Some(RealmIconUpdate {
            icon_url: text("icon_url")?,
            icon_source: text("icon_source").unwrap_or_default(),
        })
    }

    /// Reads this as the body of a `realm` event that changes whether only administrators may change
    /// profile pictures. Zulip sends it as an `update` of that one property. An `update_dict` with
    /// `avatar_changes_disabled` in its `data` counts too. `None` for every other `realm` event and
    /// when the value is not a boolean.
    pub fn parse_realm_avatar_changes_disabled(&self) -> Option<bool> {
        self.realm_property("avatar_changes_disabled")?.as_bool()
    }

    /// The new value of `name`, if this `realm` event changes it.
    fn realm_property(&self, name: &str) -> Option<&Value> {
        match self.op.as_deref()? {
            "update" if self.fields.get("property")?.as_str() == Some(name) => {
                self.fields.get("value")
            }
            "update_dict" => self.fields.get("data")?.get(name),
            _ => None,
        }
    }

    /// Reads this as the body of a `realm` event that changes the time limit for deleting one's
    /// own messages. The inner `None` means there is no limit. The outer `None` is for every other
    /// `realm` event.
    pub fn parse_realm_message_delete_limit(&self) -> Option<Option<u64>> {
        let value = self.realm_property("message_content_delete_limit_seconds")?;
        if value.is_null() {
            Some(None)
        } else {
            value.as_u64().map(Some)
        }
    }

    /// Reads this as the body of a `user_settings` event that changes `presence_enabled`. `None` for
    /// every other setting and when the value is not a boolean.
    pub fn parse_user_settings_presence_enabled(&self) -> Option<bool> {
        let is_presence = self.op.as_deref() == Some("update")
            && self.fields.get("property").and_then(Value::as_str) == Some("presence_enabled");
        self.fields.get("value").filter(|_| is_presence)?.as_bool()
    }

    /// Reads this as the body of a `user_status` event: whose status it is, and the status with the
    /// parts the event names replaced in `current`. An event leaves out what did not change, and
    /// from older servers it can be about `away` alone. `None` without a user ID.
    pub fn parse_user_status(
        &self,
        current: impl FnOnce(u64) -> UserStatusDto,
    ) -> Option<(u64, UserStatusDto)> {
        let user_id = self.fields.get("user_id")?.as_u64()?;
        let mut status = current(user_id);
        let text = |key: &str| self.fields.get(key)?.as_str().map(str::to_owned);
        if let Some(status_text) = text("status_text") {
            status.status_text = status_text;
        }
        if let Some(emoji_name) = text("emoji_name") {
            status.emoji_name = emoji_name;
            status.emoji_code = text("emoji_code").unwrap_or_default();
            status.reaction_type = text("reaction_type").unwrap_or_default();
        }
        Some((user_id, status))
    }

    /// Reads this as the body of a `stream` event. `None` for an unknown `op` or missing fields.
    /// A malformed entry in a `create` or `delete` list is skipped and the others are kept.
    pub fn parse_stream(&self) -> Option<StreamEvent> {
        let list = |key: &str| self.fields.get(key).and_then(Value::as_array);
        match self.op.as_deref()? {
            "create" => {
                let streams = list("streams")?.iter();
                Some(StreamEvent::Create(
                    streams
                        .filter_map(|s| SubscriptionDto::deserialize(s).ok())
                        .collect(),
                ))
            }
            "update" => {
                let value = self.fields.get("value");
                let change = match self.fields.get("property")?.as_str()? {
                    "name" => StreamChange::Name(value?.as_str()?.to_owned()),
                    "is_archived" => StreamChange::Archived(value?.as_bool()?),
                    "description" => StreamChange::Description(value?.as_str()?.to_owned()),
                    "invite_only" => StreamChange::InviteOnly(value?.as_bool()?),
                    _ => StreamChange::Other,
                };
                Some(StreamEvent::Update {
                    stream_id: self.fields.get("stream_id")?.as_u64()?,
                    change,
                })
            }
            // Newer servers send `stream_ids`; older ones send only the `streams` objects.
            "delete" => {
                let ids = match list("stream_ids") {
                    Some(ids) => ids.iter().filter_map(Value::as_u64).collect(),
                    None => list("streams")?
                        .iter()
                        .filter_map(|s| s.get("stream_id")?.as_u64())
                        .collect(),
                };
                Some(StreamEvent::Delete(ids))
            }
            _ => None,
        }
    }
}

/// Events from `GET /events` (docs/ground-truth.md §2.2). Unknown future types deserialize to
/// [`ZulipEvent::Unknown`].
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ZulipEvent {
    Heartbeat,
    Message {
        message: MessageDto,
        #[serde(default)]
        flags: Vec<String>,
        #[serde(default)]
        local_message_id: Option<String>,
    },
    UpdateMessage {
        #[serde(default)]
        message_id: Option<u64>,
        #[serde(default)]
        message_ids: Vec<u64>,
        #[serde(default)]
        rendering_only: bool,
        #[serde(default)]
        stream_id: Option<u64>,
        #[serde(default)]
        new_stream_id: Option<u64>,
        #[serde(default)]
        orig_subject: Option<String>,
        #[serde(default)]
        subject: Option<String>,
        #[serde(default)]
        rendered_content: Option<String>,
        /// Every flag the user has on `message_id` after the edit. `None` when the event does
        /// not mention flags, which is different from an empty list.
        #[serde(default)]
        flags: Option<Vec<String>>,
        /// Seconds since the epoch.
        #[serde(default)]
        edit_timestamp: Option<i64>,
    },
    DeleteMessage {
        #[serde(default)]
        message_ids: Vec<u64>,
        #[serde(default)]
        message_id: Option<u64>,
        #[serde(default)]
        message_type: Option<String>,
        #[serde(default)]
        stream_id: Option<u64>,
        #[serde(default)]
        topic: Option<String>,
    },
    UpdateMessageFlags {
        op: FlagOp,
        flag: String,
        #[serde(default)]
        messages: Vec<u64>,
        #[serde(default)]
        all: bool,
        /// Keyed by message ID as a decimal string. Sent with `op: "remove"` and
        /// `flag: "read"` so clients can restore unread state for messages they never loaded.
        #[serde(default)]
        message_details: BTreeMap<String, FlagMessageDetail>,
    },
    Reaction {
        op: String,
        message_id: u64,
        user_id: u64,
        emoji_name: String,
        emoji_code: String,
        reaction_type: String,
    },
    Submessage {
        message_id: u64,
        sender_id: u64,
        submessage_id: u64,
        msg_type: String,
        content: String,
    },
    UserTopic(UserTopicDto),
    Subscription {
        op: String,
        #[serde(default)]
        stream_id: Option<u64>,
        #[serde(default)]
        property: Option<String>,
        #[serde(default)]
        value: Option<Value>,
        /// Present for `op: "add"` (full objects) and `op: "remove"` (ID and name only).
        #[serde(default)]
        subscriptions: Vec<SubscriptionDto>,
        #[serde(flatten)]
        rest: Map<String, Value>,
    },
    Typing {
        op: String,
        /// `"stream"` or `"direct"` on current servers; older ones send `"private"`.
        #[serde(default)]
        message_type: Option<String>,
        #[serde(default)]
        stream_id: Option<u64>,
        #[serde(default)]
        topic: Option<String>,
        #[serde(default)]
        sender: Option<TypingUserDto>,
        #[serde(default)]
        recipients: Vec<TypingUserDto>,
        #[serde(flatten)]
        rest: Map<String, Value>,
    },
    AlertWords(RawEvent),
    Attachment(RawEvent),
    ChannelFolder(RawEvent),
    CustomProfileFields(RawEvent),
    DefaultStreamGroups(RawEvent),
    DefaultStreams(RawEvent),
    Device(RawEvent),
    Drafts(RawEvent),
    HasGoogleMeetToken(RawEvent),
    HasWebexToken(RawEvent),
    HasZoomToken(RawEvent),
    InvitesChanged(RawEvent),
    MutedTopics(RawEvent),
    MutedUsers(RawEvent),
    NavigationView(RawEvent),
    OnboardingSteps(RawEvent),
    Presence(RawEvent),
    Realm(RawEvent),
    RealmBot(RawEvent),
    RealmDomains(RawEvent),
    RealmEmoji(RawEvent),
    RealmExport(RawEvent),
    RealmExportConsent(RawEvent),
    RealmFilters(RawEvent),
    RealmLinkifiers(RawEvent),
    RealmPlaygrounds(RawEvent),
    RealmUser(RawEvent),
    RealmUserSettingsDefaults(RawEvent),
    Reminders(RawEvent),
    Restart(RawEvent),
    SavedSnippets(RawEvent),
    ScheduledMessages(RawEvent),
    Stream(RawEvent),
    TypingEditMessage(RawEvent),
    UrlEmbedData(RawEvent),
    UserGroup(RawEvent),
    UserSettings(RawEvent),
    UserStatus(RawEvent),
    WebReloadClient(RawEvent),
    #[serde(other)]
    Unknown,
}

/// `Debug` never prints `rendered_content`, `Submessage::content`, `message_details`,
/// `subscriptions`, or the free-form maps of `Subscription` and `Typing` events (which can
/// carry emails); collections print as counts or IDs. Raw events print through [`RawEvent`]'s
/// redacted `Debug`.
impl fmt::Debug for ZulipEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        macro_rules! raw {
            ($name:literal, $raw:expr) => {
                f.debug_tuple($name).field($raw).finish()
            };
        }
        match self {
            Self::Heartbeat => f.write_str("Heartbeat"),
            Self::Unknown => f.write_str("Unknown"),
            Self::Message {
                message,
                flags,
                local_message_id,
            } => f
                .debug_struct("Message")
                .field("message", message)
                .field("flags", flags)
                .field("local_message_id", local_message_id)
                .finish(),
            Self::UpdateMessage {
                message_id,
                message_ids,
                rendering_only,
                stream_id,
                new_stream_id,
                orig_subject,
                subject,
                rendered_content,
                flags,
                edit_timestamp,
            } => f
                .debug_struct("UpdateMessage")
                .field("message_id", message_id)
                .field("message_ids", message_ids)
                .field("rendering_only", rendering_only)
                .field("stream_id", stream_id)
                .field("new_stream_id", new_stream_id)
                .field("orig_subject", orig_subject)
                .field("subject", subject)
                .field(
                    "rendered_content",
                    &rendered_content.as_ref().map(|_| REDACTED),
                )
                .field("flags", flags)
                .field("edit_timestamp", edit_timestamp)
                .finish(),
            Self::DeleteMessage {
                message_ids,
                message_id,
                message_type,
                stream_id,
                topic,
            } => f
                .debug_struct("DeleteMessage")
                .field("message_ids", message_ids)
                .field("message_id", message_id)
                .field("message_type", message_type)
                .field("stream_id", stream_id)
                .field("topic", topic)
                .finish(),
            Self::UpdateMessageFlags {
                op,
                flag,
                messages,
                all,
                message_details,
            } => f
                .debug_struct("UpdateMessageFlags")
                .field("op", op)
                .field("flag", flag)
                .field("messages", messages)
                .field("all", all)
                .field("message_details_count", &message_details.len())
                .finish(),
            Self::Reaction {
                op,
                message_id,
                user_id,
                emoji_name,
                emoji_code,
                reaction_type,
            } => f
                .debug_struct("Reaction")
                .field("op", op)
                .field("message_id", message_id)
                .field("user_id", user_id)
                .field("emoji_name", emoji_name)
                .field("emoji_code", emoji_code)
                .field("reaction_type", reaction_type)
                .finish(),
            Self::Submessage {
                message_id,
                sender_id,
                submessage_id,
                msg_type,
                content: _,
            } => f
                .debug_struct("Submessage")
                .field("message_id", message_id)
                .field("sender_id", sender_id)
                .field("submessage_id", submessage_id)
                .field("msg_type", msg_type)
                .field("content", &REDACTED)
                .finish(),
            Self::UserTopic(dto) => f.debug_tuple("UserTopic").field(dto).finish(),
            Self::Subscription {
                op,
                stream_id,
                property,
                value: _,
                subscriptions,
                rest,
            } => f
                .debug_struct("Subscription")
                .field("op", op)
                .field("stream_id", stream_id)
                .field("property", property)
                .field("value", &REDACTED)
                .field("subscriptions_count", &subscriptions.len())
                .field("rest_field_count", &rest.len())
                .finish(),
            Self::Typing {
                op,
                message_type,
                stream_id,
                topic,
                sender,
                recipients,
                rest,
            } => {
                let recipient_ids: Vec<u64> = recipients.iter().map(|r| r.user_id).collect();
                f.debug_struct("Typing")
                    .field("op", op)
                    .field("message_type", message_type)
                    .field("stream_id", stream_id)
                    .field("topic", topic)
                    .field("sender_id", &sender.map(|s| s.user_id))
                    .field("recipient_ids", &recipient_ids)
                    .field("rest_field_count", &rest.len())
                    .finish()
            }
            Self::AlertWords(r) => raw!("AlertWords", r),
            Self::Attachment(r) => raw!("Attachment", r),
            Self::ChannelFolder(r) => raw!("ChannelFolder", r),
            Self::CustomProfileFields(r) => raw!("CustomProfileFields", r),
            Self::DefaultStreamGroups(r) => raw!("DefaultStreamGroups", r),
            Self::DefaultStreams(r) => raw!("DefaultStreams", r),
            Self::Device(r) => raw!("Device", r),
            Self::Drafts(r) => raw!("Drafts", r),
            Self::HasGoogleMeetToken(r) => raw!("HasGoogleMeetToken", r),
            Self::HasWebexToken(r) => raw!("HasWebexToken", r),
            Self::HasZoomToken(r) => raw!("HasZoomToken", r),
            Self::InvitesChanged(r) => raw!("InvitesChanged", r),
            Self::MutedTopics(r) => raw!("MutedTopics", r),
            Self::MutedUsers(r) => raw!("MutedUsers", r),
            Self::NavigationView(r) => raw!("NavigationView", r),
            Self::OnboardingSteps(r) => raw!("OnboardingSteps", r),
            Self::Presence(r) => raw!("Presence", r),
            Self::Realm(r) => raw!("Realm", r),
            Self::RealmBot(r) => raw!("RealmBot", r),
            Self::RealmDomains(r) => raw!("RealmDomains", r),
            Self::RealmEmoji(r) => raw!("RealmEmoji", r),
            Self::RealmExport(r) => raw!("RealmExport", r),
            Self::RealmExportConsent(r) => raw!("RealmExportConsent", r),
            Self::RealmFilters(r) => raw!("RealmFilters", r),
            Self::RealmLinkifiers(r) => raw!("RealmLinkifiers", r),
            Self::RealmPlaygrounds(r) => raw!("RealmPlaygrounds", r),
            Self::RealmUser(r) => raw!("RealmUser", r),
            Self::RealmUserSettingsDefaults(r) => raw!("RealmUserSettingsDefaults", r),
            Self::Reminders(r) => raw!("Reminders", r),
            Self::Restart(r) => raw!("Restart", r),
            Self::SavedSnippets(r) => raw!("SavedSnippets", r),
            Self::ScheduledMessages(r) => raw!("ScheduledMessages", r),
            Self::Stream(r) => raw!("Stream", r),
            Self::TypingEditMessage(r) => raw!("TypingEditMessage", r),
            Self::UrlEmbedData(r) => raw!("UrlEmbedData", r),
            Self::UserGroup(r) => raw!("UserGroup", r),
            Self::UserSettings(r) => raw!("UserSettings", r),
            Self::UserStatus(r) => raw!("UserStatus", r),
            Self::WebReloadClient(r) => raw!("WebReloadClient", r),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_term_constructors_serialize_in_operator_form() {
        let terms = vec![
            NarrowTerm::has("link"),
            NarrowTerm::sender_id(7),
            NarrowTerm::sender_email("a@b.test"),
            NarrowTerm::search("release notes"),
            NarrowTerm::channel_name("my chan"),
            NarrowTerm::is("muted").negated(),
        ];
        let json = serde_json::to_value(&terms).unwrap_or_default();
        assert_eq!(
            json,
            serde_json::json!([
                {"operator": "has", "operand": "link", "negated": false},
                {"operator": "sender", "operand": 7, "negated": false},
                {"operator": "sender", "operand": "a@b.test", "negated": false},
                {"operator": "search", "operand": "release notes", "negated": false},
                {"operator": "channel", "operand": "my chan", "negated": false},
                {"operator": "is", "operand": "muted", "negated": true},
            ])
        );
    }

    #[test]
    fn narrow_term_debug_hides_search_and_email_operands() {
        let terms = [
            NarrowTerm::search("swordfish plan"),
            NarrowTerm::sender_email("owner@zune.test").negated(),
            NarrowTerm::new("dm", "owner@zune.test"),
            NarrowTerm::new("dm", serde_json::json!(["owner@zune.test"])),
        ];
        let query = GetMessagesQuery::newest(terms.to_vec(), 10);
        let out = format!("{terms:?} {query:?}");
        assert!(!out.contains("swordfish"), "{out}");
        assert!(!out.contains("owner@"), "{out}");
        assert!(out.contains("operand_len: 14"), "{out}");
        let shown = format!(
            "{:?}",
            [
                NarrowTerm::channel(9),
                NarrowTerm::is("starred"),
                NarrowTerm::dm(&[3, 4]),
                NarrowTerm::sender_id(5),
            ]
        );
        assert!(
            shown.contains("starred") && shown.contains("Number(9)"),
            "{shown}"
        );
    }

    #[test]
    fn events_parse_known_unknown_and_malformed() -> Result<(), serde_json::Error> {
        let body = r#"{"result":"success","msg":"","events":[
            {"id":1,"type":"heartbeat"},
            {"id":2,"type":"some_future_event","x":1},
            {"id":3,"type":"update_message_flags","op":"add","flag":"read","messages":[5,6],"all":false},
            {"id":4,"type":"reaction","op":"add"},
            {"id":5,"type":"user_topic","stream_id":9,"topic_name":"t","last_updated":1,"visibility_policy":3},
            {"id":6,"type":"restart","zulip_version":"13.5","immediate":false}
        ]}"#;
        let parsed: EventsResponse = serde_json::from_str(body)?;
        let events: Vec<_> = parsed.events.into_iter().map(|e| (e.id, e.event)).collect();
        assert_eq!(events[0], (1, ZulipEvent::Heartbeat));
        assert_eq!(events[1], (2, ZulipEvent::Unknown));
        assert!(
            matches!(&events[2].1, ZulipEvent::UpdateMessageFlags { op: FlagOp::Add, messages, .. } if messages == &[5, 6])
        );
        assert_eq!(events[3], (4, ZulipEvent::Unknown));
        assert!(matches!(&events[4].1, ZulipEvent::UserTopic(t) if t.visibility_policy == 3));
        assert!(matches!(&events[5].1, ZulipEvent::Restart(_)));
        Ok(())
    }

    #[test]
    fn message_debug_hides_body_and_email() -> Result<(), serde_json::Error> {
        let msg: MessageDto = serde_json::from_str(
            r#"{"id":7,"sender_id":2,"sender_full_name":"Owner One","sender_email":"owner@zune.test",
                "type":"stream","stream_id":9,"subject":"t","display_recipient":"general",
                "content":"<p>private words</p>","timestamp":1}"#,
        )?;
        let shown = format!("{msg:?}");
        assert!(!shown.contains("private words"));
        assert!(!shown.contains("owner@zune.test"));
        assert!(msg.is_channel_message());
        Ok(())
    }

    #[test]
    fn send_request_form_uses_modern_types() {
        let req = SendMessageRequest {
            to: MessageDestination::Direct {
                user_ids: vec![3, 4],
            },
            content: "hi".to_owned(),
            queue_id: None,
            local_id: None,
            read_by_sender: Some(true),
            idempotency_key: Some("6f0a2f1e-1c1d-4f4e-9d5a-0123456789ab".to_owned()),
        };
        let form = req.to_form();
        assert!(form.contains(&("type", "direct".to_owned())));
        assert!(form.contains(&("to", "[3,4]".to_owned())));
        assert!(form.iter().all(|(_, value)| !value.contains("6f0a2f1e")));
        let shown = format!("{req:?}");
        assert!(!shown.contains("hi\""), "{shown}");
        assert!(!shown.contains("6f0a2f1e"), "{shown}");
        assert!(shown.contains("has_idempotency_key: true"), "{shown}");
    }

    #[test]
    fn submessage_debug_hides_content() {
        let sub = SubmessageDto {
            id: 1,
            message_id: 22,
            sender_id: 8,
            msg_type: "widget".to_owned(),
            content: r#"{"widget_type":"poll","extra_data":{"question":"secret lunch plan"}}"#
                .to_owned(),
        };
        let shown = format!("{sub:?}");
        assert!(!shown.contains("secret lunch plan"));
        assert!(!shown.contains("widget_type"));
        assert!(shown.contains("message_id: 22"));
        assert!(shown.contains("[REDACTED]"));
    }

    const MESSAGES_CHANNEL: &str =
        include_str!("../../../fixtures/zulip-13.5/messages_channel.json");
    const REGISTER: &str = include_str!("../../../fixtures/zulip-13.5/register.json");

    #[test]
    fn fixture_widget_messages_carry_submessages() -> Result<(), serde_json::Error> {
        let resp: GetMessagesResponse = serde_json::from_str(MESSAGES_CHANNEL)?;
        let find = |id: u64| resp.messages.iter().find(|m| m.id == id);
        let poll = find(22).map(|m| m.submessages.clone()).unwrap_or_default();
        assert_eq!(poll.len(), 1);
        assert_eq!(poll[0].msg_type, "widget");
        assert_eq!(poll[0].message_id, 22);
        assert!(poll[0].content.contains("\"poll\""));
        let todo = find(23).map(|m| m.submessages.clone()).unwrap_or_default();
        assert_eq!(todo.len(), 1);
        assert_eq!(todo[0].message_id, 23);
        assert!(todo[0].content.contains("\"todo\""));
        Ok(())
    }

    #[test]
    fn register_fixture_recent_dms_absent_null_or_populated() -> Result<(), serde_json::Error> {
        let reg: RegisterResponse = serde_json::from_str(REGISTER)?;
        assert_eq!(reg.recent_private_conversations, None);

        let mut raw: Value = serde_json::from_str(REGISTER)?;
        raw["recent_private_conversations"] = Value::Null;
        let reg: RegisterResponse = serde_json::from_value(raw.clone())?;
        assert_eq!(reg.recent_private_conversations, None);

        raw["recent_private_conversations"] =
            serde_json::json!([{"user_ids": [9], "max_message_id": 42}]);
        let reg: RegisterResponse = serde_json::from_value(raw)?;
        assert_eq!(
            reg.recent_private_conversations,
            Some(vec![RecentDmDto {
                user_ids: vec![9],
                max_message_id: 42
            }])
        );
        Ok(())
    }

    const EVENTS_SAMPLE: &str = include_str!("../../../fixtures/zulip-13.5/events_sample.json");
    const EMAIL: &str = "alice@zune.test";

    fn parse_event(json: Value) -> Result<ZulipEvent, serde_json::Error> {
        Ok(serde_json::from_value::<ZulipEventEnvelope>(json)?.event)
    }

    #[test]
    fn events_sample_fixture_parses_edit_timestamp_and_reaction() -> Result<(), serde_json::Error> {
        let resp: EventsResponse = serde_json::from_str(EVENTS_SAMPLE)?;
        let by_id = |id: i64| resp.events.iter().find(|e| e.id == id).map(|e| &e.event);
        assert!(resp.events.iter().all(|e| e.event != ZulipEvent::Unknown));
        let Some(ZulipEvent::UpdateMessage {
            message_id,
            edit_timestamp,
            rendering_only,
            rendered_content,
            ..
        }) = by_id(11)
        else {
            panic!("event 11 is not update_message: {:?}", by_id(11));
        };
        assert_eq!(*message_id, Some(25));
        assert_eq!(*edit_timestamp, Some(1_797_743_375));
        assert!(!rendering_only);
        assert!(rendered_content.is_some());
        let shown = format!("{:?}", by_id(11));
        assert!(shown.contains("edit_timestamp: Some(1797743375)"));
        assert!(!shown.contains("edited"));

        let Some(ZulipEvent::Reaction {
            op,
            message_id,
            user_id,
            emoji_name,
            emoji_code,
            reaction_type,
        }) = by_id(12)
        else {
            panic!("event 12 is not reaction: {:?}", by_id(12));
        };
        assert_eq!(
            (op.as_str(), *message_id, *user_id),
            ("add", 15, 9),
            "reaction fields"
        );
        assert_eq!(
            (
                emoji_name.as_str(),
                emoji_code.as_str(),
                reaction_type.as_str()
            ),
            ("tada", "1f389", "unicode_emoji")
        );
        Ok(())
    }

    #[test]
    fn update_message_tells_missing_flags_from_empty_ones() -> Result<(), serde_json::Error> {
        for (flags, want) in [
            (None, None),
            (Some(serde_json::json!([])), Some(Vec::new())),
            (
                Some(serde_json::json!(["read"])),
                Some(vec!["read".to_owned()]),
            ),
        ] {
            let mut raw = serde_json::json!({"id": 1, "type": "update_message", "message_id": 5});
            if let Some(flags) = flags {
                raw["flags"] = flags;
            }
            let ZulipEvent::UpdateMessage { flags, .. } = parse_event(raw)? else {
                panic!("not an update_message event");
            };
            assert_eq!(flags, want);
        }
        Ok(())
    }

    #[test]
    fn channel_typing_event_keeps_ids_and_drops_email() -> Result<(), serde_json::Error> {
        let event = parse_event(serde_json::json!({
            "id": 1, "type": "typing", "op": "start", "message_type": "stream",
            "sender": {"user_id": 8, "email": EMAIL}, "stream_id": 4, "topic": "lunch"
        }))?;
        let ZulipEvent::Typing {
            op,
            message_type,
            stream_id,
            topic,
            sender,
            recipients,
            ..
        } = &event
        else {
            panic!("not a typing event: {event:?}");
        };
        assert_eq!(op, "start");
        assert_eq!(message_type.as_deref(), Some("stream"));
        assert_eq!(*stream_id, Some(4));
        assert_eq!(topic.as_deref(), Some("lunch"));
        assert_eq!(*sender, Some(TypingUserDto { user_id: 8 }));
        assert!(recipients.is_empty());
        let shown = format!("{event:?}");
        assert!(!shown.contains(EMAIL), "{shown}");
        assert!(shown.contains("sender_id: Some(8)"), "{shown}");

        let event = parse_event(serde_json::json!({
            "id": 2, "type": "typing", "op": "stop", "message_type": "channel",
            "sender": {"user_id": 8, "email": EMAIL}, "stream_id": 4, "topic": "lunch"
        }))?;
        assert!(matches!(
            &event,
            ZulipEvent::Typing { op, message_type: Some(t), .. } if op == "stop" && t == "channel"
        ));
        Ok(())
    }

    #[test]
    fn direct_typing_event_keeps_recipient_ids_and_drops_emails() -> Result<(), serde_json::Error> {
        for kind in ["direct", "private"] {
            let event = parse_event(serde_json::json!({
                "id": 3, "type": "typing", "op": "start", "message_type": kind,
                "sender": {"user_id": 8, "email": EMAIL},
                "recipients": [
                    {"user_id": 8, "email": EMAIL},
                    {"user_id": 9, "email": "bob@zune.test"}
                ]
            }))?;
            let ZulipEvent::Typing {
                message_type,
                sender,
                recipients,
                rest,
                ..
            } = &event
            else {
                panic!("not a typing event: {event:?}");
            };
            assert_eq!(message_type.as_deref(), Some(kind));
            assert_eq!(*sender, Some(TypingUserDto { user_id: 8 }));
            assert_eq!(
                recipients,
                &[TypingUserDto { user_id: 8 }, TypingUserDto { user_id: 9 }]
            );
            assert!(
                rest.is_empty(),
                "sender and recipients are not left in rest"
            );
            let shown = format!("{event:?}");
            assert!(!shown.contains(EMAIL), "{shown}");
            assert!(!shown.contains("bob@zune.test"), "{shown}");
            assert!(shown.contains("recipient_ids: [8, 9]"), "{shown}");
        }
        Ok(())
    }

    #[test]
    fn update_message_flags_parses_message_details() -> Result<(), serde_json::Error> {
        let event = parse_event(serde_json::json!({
            "id": 4, "type": "update_message_flags", "op": "remove", "flag": "read",
            "messages": [30, 31, 32], "all": false,
            "message_details": {
                "30": {"type": "stream", "mentioned": true, "stream_id": 4,
                       "topic": "secret topic", "unmuted_stream_msg": true},
                "31": {"type": "private", "user_ids": [8]},
                "32": {"type": "private", "user_ids": []}
            }
        }))?;
        let ZulipEvent::UpdateMessageFlags {
            op,
            messages,
            message_details,
            ..
        } = &event
        else {
            panic!("not update_message_flags: {event:?}");
        };
        assert_eq!(*op, FlagOp::Remove);
        assert_eq!(messages, &[30, 31, 32]);
        assert_eq!(message_details.len(), 3);
        let channel = &message_details["30"];
        assert_eq!(channel.message_type, "stream");
        assert!(channel.mentioned);
        assert_eq!(channel.stream_id, Some(4));
        assert_eq!(channel.topic.as_deref(), Some("secret topic"));
        assert_eq!(message_details["31"].user_ids, vec![8]);
        assert!(!message_details["31"].mentioned);
        assert!(message_details["32"].user_ids.is_empty());

        let shown = format!("{event:?}");
        assert!(shown.contains("message_details_count: 3"), "{shown}");
        assert!(!shown.contains("secret topic"), "{shown}");
        let detail = format!("{channel:?}");
        assert!(detail.contains("has_topic: true"), "{detail}");
        assert!(!detail.contains("secret topic"), "{detail}");

        // Without details (op "add"), the map is empty.
        let event = parse_event(serde_json::json!({
            "id": 5, "type": "update_message_flags", "op": "add", "flag": "starred",
            "messages": [30], "all": false
        }))?;
        assert!(matches!(
            &event,
            ZulipEvent::UpdateMessageFlags { message_details, .. } if message_details.is_empty()
        ));
        Ok(())
    }

    #[test]
    fn subscription_add_and_remove_parse_subscription_lists() -> Result<(), serde_json::Error> {
        let event = parse_event(serde_json::json!({
            "id": 6, "type": "subscription", "op": "add",
            "subscriptions": [{
                "stream_id": 12, "name": "design", "is_muted": true, "pin_to_top": false,
                "color": "#c2c2c2", "email_address": "design.abc@zune.test",
                "subscribers": [8, 9], "description": "Design talk"
            }]
        }))?;
        let ZulipEvent::Subscription {
            op, subscriptions, ..
        } = &event
        else {
            panic!("not a subscription event: {event:?}");
        };
        assert_eq!(op, "add");
        assert_eq!(
            subscriptions,
            &[SubscriptionDto {
                stream_id: 12,
                name: "design".to_owned(),
                is_muted: true,
                pin_to_top: false,
                color: Some("#c2c2c2".to_owned()),
                is_archived: false,
                description: "Design talk".to_owned(),
                invite_only: false,
            }]
        );
        let shown = format!("{event:?}");
        assert!(shown.contains("subscriptions_count: 1"), "{shown}");
        assert!(!shown.contains("design.abc@zune.test"), "{shown}");
        assert!(!shown.contains("Design talk"), "{shown}");

        let event = parse_event(serde_json::json!({
            "id": 7, "type": "subscription", "op": "remove",
            "subscriptions": [{"stream_id": 12, "name": "design"}]
        }))?;
        assert!(matches!(
            &event,
            ZulipEvent::Subscription { op, subscriptions, .. }
                if op == "remove" && subscriptions.len() == 1 && subscriptions[0].stream_id == 12
        ));

        let event = parse_event(serde_json::json!({
            "id": 8, "type": "subscription", "op": "update", "stream_id": 12,
            "property": "is_muted", "value": false
        }))?;
        assert!(matches!(
            &event,
            ZulipEvent::Subscription { op, subscriptions, stream_id: Some(12), .. }
                if op == "update" && subscriptions.is_empty()
        ));
        Ok(())
    }

    #[test]
    fn register_reads_typing_periods() -> Result<(), serde_json::Error> {
        let reg: RegisterResponse = serde_json::from_str(REGISTER)?;
        assert_eq!(
            reg.server_typing_started_expiry_period_milliseconds,
            Some(45_000)
        );
        assert_eq!(
            reg.server_typing_stopped_wait_period_milliseconds,
            Some(12_000)
        );
        assert_eq!(
            reg.server_typing_started_wait_period_milliseconds,
            Some(30_000)
        );
        let mut raw: Value = serde_json::from_str(REGISTER)?;
        if let Some(obj) = raw.as_object_mut() {
            obj.remove("server_typing_started_expiry_period_milliseconds");
        }
        let without: RegisterResponse = serde_json::from_value(raw)?;
        assert_eq!(
            without.server_typing_started_expiry_period_milliseconds,
            None
        );
        Ok(())
    }

    #[test]
    fn raw_message_debug_hides_content() -> Result<(), serde_json::Error> {
        let raw: RawMessageResponse = serde_json::from_str(
            r#"{"result":"success","msg":"","raw_content":"secret **plan**","message":{"id":4}}"#,
        )?;
        assert_eq!(raw.raw_content, "secret **plan**");
        let shown = format!("{raw:?}");
        assert!(!shown.contains("secret"), "{shown}");
        assert!(shown.contains("raw_content_len: 15"), "{shown}");
        Ok(())
    }

    #[test]
    fn upload_response_debug_hides_url_and_filename() -> Result<(), serde_json::Error> {
        let upload: UploadResponse = serde_json::from_str(
            r#"{"result":"success","msg":"","uri":"/user_uploads/1/ab/payroll.pdf",
                "url":"/user_uploads/1/ab/payroll.pdf","filename":"payroll.pdf"}"#,
        )?;
        assert_eq!(upload.url, "/user_uploads/1/ab/payroll.pdf");
        assert_eq!(upload.filename.as_deref(), Some("payroll.pdf"));
        let shown = format!("{upload:?}");
        assert!(!shown.contains("payroll"), "{shown}");
        assert!(!shown.contains("user_uploads"), "{shown}");
        assert!(shown.contains("url_len: 30"), "{shown}");
        assert!(shown.contains("has_filename: true"), "{shown}");
        Ok(())
    }

    #[test]
    fn register_reads_realm_emoji_and_editing_setting() -> Result<(), serde_json::Error> {
        let mut raw: Value = serde_json::from_str(REGISTER)?;
        raw["realm_emoji"] = serde_json::json!({
            "1": {"id": "1", "name": "zune", "source_url": "/user_avatars/2/emoji/images/1.png",
                  "deactivated": false, "author_id": 5},
            "2": {"id": "2", "name": "old", "source_url": "/user_avatars/2/emoji/images/2.png",
                  "deactivated": true}
        });
        raw["realm_allow_message_editing"] = true.into();
        let reg: RegisterResponse = serde_json::from_value(raw)?;
        let emoji = reg.realm_emoji.unwrap_or_default();
        assert_eq!(emoji.len(), 2);
        assert_eq!(
            emoji.get("1"),
            Some(&RealmEmojiDto {
                id: "1".to_owned(),
                name: "zune".to_owned(),
                source_url: "/user_avatars/2/emoji/images/1.png".to_owned(),
                deactivated: false,
            })
        );
        assert!(emoji.get("2").is_some_and(|e| e.deactivated));
        assert_eq!(reg.realm_allow_message_editing, Some(true));

        let mut raw: Value = serde_json::from_str(REGISTER)?;
        if let Some(obj) = raw.as_object_mut() {
            obj.remove("realm_emoji");
            obj.remove("realm_allow_message_editing");
        }
        let without: RegisterResponse = serde_json::from_value(raw)?;
        assert_eq!(without.realm_emoji, None);
        assert_eq!(without.realm_allow_message_editing, None);
        Ok(())
    }

    #[test]
    fn register_reads_inactive_users_and_unsubscribed_channels() -> Result<(), serde_json::Error> {
        let mut raw: Value = serde_json::from_str(REGISTER)?;
        raw["realm_non_active_users"] = serde_json::json!([
            {"user_id": 90, "full_name": "Gone User", "is_bot": false, "is_active": false}
        ]);
        raw["unsubscribed"] = serde_json::json!([
            {"stream_id": 91, "name": "left", "is_muted": true, "color": "#fff"}
        ]);
        raw["never_subscribed"] = serde_json::json!([{"stream_id": 92, "name": "other"}]);
        let reg: RegisterResponse = serde_json::from_value(raw)?;
        let gone = reg.realm_non_active_users.unwrap_or_default();
        assert_eq!(gone.len(), 1);
        assert_eq!(gone[0].full_name, "Gone User");
        let bots = reg.cross_realm_bots.unwrap_or_default();
        assert_eq!(bots.len(), 3, "from the recorded fixture");
        assert!(bots.iter().all(|b| b.is_bot && !b.full_name.is_empty()));
        assert!(reg.unsubscribed.is_some_and(|c| c[0].is_muted));
        assert_eq!(
            reg.never_subscribed,
            Some(vec![SubscriptionDto {
                stream_id: 92,
                name: "other".to_owned(),
                is_muted: false,
                pin_to_top: false,
                color: None,
                is_archived: false,
                description: String::new(),
                invite_only: false,
            }])
        );

        let mut raw: Value = serde_json::from_str(REGISTER)?;
        if let Some(obj) = raw.as_object_mut() {
            for key in [
                "realm_non_active_users",
                "cross_realm_bots",
                "unsubscribed",
                "never_subscribed",
            ] {
                obj.remove(key);
            }
        }
        let without: RegisterResponse = serde_json::from_value(raw)?;
        assert_eq!(without.realm_non_active_users, None);
        assert_eq!(without.cross_realm_bots, None);
        assert_eq!(without.unsubscribed, None);
        assert_eq!(without.never_subscribed, None);
        Ok(())
    }

    #[test]
    fn logged_event_types_cannot_forge_log_lines() {
        for (event_type, want) in [
            (Some("update_message_flags"), "update_message_flags"),
            (Some("web-public"), "web-public"),
            (
                Some("x\n2026-12-25 ERROR login\r\u{1b}[31m\u{2028}y"),
                "x2026-12-25ERRORlogin31my",
            ),
            (Some("ünï\0code\u{202e}"), "ncode"),
            (Some(""), ""),
            (None, ""),
        ] {
            assert_eq!(loggable_event_type(event_type), want, "{event_type:?}");
        }
        assert_eq!(loggable_event_type(Some(&"a".repeat(10_000))).len(), 64);
        assert_eq!(loggable_event_type(Some(&"\n".repeat(10_000))), "");
    }

    fn raw_realm_user(json: Value) -> Result<RawEvent, Box<dyn std::error::Error>> {
        match parse_event(json)? {
            ZulipEvent::RealmUser(raw) => Ok(raw),
            other => Err(format!("not realm_user: {other:?}").into()),
        }
    }

    fn raw_stream(json: Value) -> Result<RawEvent, Box<dyn std::error::Error>> {
        match parse_event(json)? {
            ZulipEvent::Stream(raw) => Ok(raw),
            other => Err(format!("not stream: {other:?}").into()),
        }
    }

    #[test]
    fn realm_user_events_parse_by_op() -> Result<(), Box<dyn std::error::Error>> {
        let event = |op: &str, person: Value| {
            raw_realm_user(
                serde_json::json!({"id": 1, "type": "realm_user", "op": op, "person": person}),
            )
        };
        let add = event(
            "add",
            serde_json::json!({
                "user_id": 12, "full_name": "New Person", "is_bot": false, "email": EMAIL,
                "avatar_url": null, "role": 400, "is_active": true
            }),
        )?;
        assert!(!format!("{add:?}").contains(EMAIL));
        assert_eq!(
            add.parse_realm_user(),
            Some(RealmUserEvent::Add(UserDto {
                user_id: 12,
                full_name: "New Person".to_owned(),
                is_bot: false,
                avatar_url: None,
            }))
        );

        let nothing = RealmUserUpdate {
            user_id: 12,
            full_name: None,
            avatar_url: None,
            avatar_source: None,
            is_active: None,
        };
        for (person, want) in [
            (
                serde_json::json!({"user_id": 12, "full_name": "Renamed"}),
                RealmUserUpdate {
                    full_name: Some("Renamed".to_owned()),
                    ..nothing.clone()
                },
            ),
            (
                serde_json::json!({"user_id": 12, "is_active": false}),
                RealmUserUpdate {
                    is_active: Some(false),
                    ..nothing.clone()
                },
            ),
            (
                serde_json::json!({"user_id": 12, "avatar_url": null, "avatar_source": "G"}),
                RealmUserUpdate {
                    avatar_url: Some(None),
                    avatar_source: Some("G".to_owned()),
                    ..nothing.clone()
                },
            ),
            (
                serde_json::json!({"user_id": 12, "avatar_url": "/user_avatars/2/a.png"}),
                RealmUserUpdate {
                    avatar_url: Some(Some("/user_avatars/2/a.png".to_owned())),
                    ..nothing.clone()
                },
            ),
            (serde_json::json!({"user_id": 12, "role": 300}), nothing),
        ] {
            assert_eq!(
                event("update", person)?.parse_realm_user(),
                Some(RealmUserEvent::Update(want))
            );
        }

        let remove = event(
            "remove",
            serde_json::json!({"user_id": 12, "full_name": "X"}),
        )?;
        assert_eq!(
            remove.parse_realm_user(),
            Some(RealmUserEvent::Remove { user_id: 12 })
        );
        for (op, person) in [
            ("add", serde_json::json!({"full_name": "no id"})),
            ("update", serde_json::json!({"user_id": "12"})),
            ("remove", serde_json::json!({})),
            ("made_up", serde_json::json!({"user_id": 12})),
        ] {
            assert_eq!(event(op, person)?.parse_realm_user(), None, "{op}");
        }
        assert_eq!(RawEvent::default().parse_realm_user(), None);
        Ok(())
    }

    #[test]
    fn stream_events_parse_by_op() -> Result<(), Box<dyn std::error::Error>> {
        let create = raw_stream(serde_json::json!({
            "id": 1, "type": "stream", "op": "create", "streams": [
                {"stream_id": 21, "name": "design", "invite_only": false},
                {"name": "no id"},
                {"stream_id": 22, "name": "ops", "is_archived": true}
            ]
        }))?;
        let Some(StreamEvent::Create(streams)) = create.parse_stream() else {
            return Err("create did not parse".into());
        };
        let names: Vec<_> = streams
            .iter()
            .map(|s| (s.stream_id, s.name.as_str(), s.is_archived))
            .collect();
        assert_eq!(names, [(21, "design", false), (22, "ops", true)]);

        for (property, value, change) in [
            (
                "name",
                Value::from("Design"),
                Some(StreamChange::Name("Design".to_owned())),
            ),
            (
                "is_archived",
                true.into(),
                Some(StreamChange::Archived(true)),
            ),
            (
                "description",
                "Secret plans".into(),
                Some(StreamChange::Description("Secret plans".to_owned())),
            ),
            (
                "invite_only",
                true.into(),
                Some(StreamChange::InviteOnly(true)),
            ),
            (
                "message_retention_days",
                Value::Null,
                Some(StreamChange::Other),
            ),
            ("name", 5.into(), None),
            ("description", Value::Null, None),
            ("invite_only", "yes".into(), None),
        ] {
            let update = raw_stream(serde_json::json!({
                "id": 2, "type": "stream", "op": "update", "stream_id": 21, "name": "design",
                "property": property, "value": value
            }))?;
            let want = change.map(|change| StreamEvent::Update {
                stream_id: 21,
                change,
            });
            let parsed = update.parse_stream();
            assert_eq!(parsed, want, "{property}");
            let debug = format!("{parsed:?}");
            assert!(!debug.contains("Secret plans"), "{debug}");
        }

        for body in [
            serde_json::json!({"stream_ids": [21, 22], "streams": [{"stream_id": 21}]}),
            serde_json::json!({"streams": [{"stream_id": 21, "name": "a"}, {"stream_id": 22}]}),
        ] {
            let mut event = serde_json::json!({"id": 3, "type": "stream", "op": "delete"});
            if let (Some(event), Value::Object(body)) = (event.as_object_mut(), body) {
                event.extend(body);
            }
            assert_eq!(
                raw_stream(event)?.parse_stream(),
                Some(StreamEvent::Delete(vec![21, 22]))
            );
        }
        for op in ["create", "update", "delete", "occupy"] {
            let bare = serde_json::json!({"id": 4, "type": "stream", "op": op});
            assert_eq!(raw_stream(bare)?.parse_stream(), None, "{op}");
        }
        Ok(())
    }

    fn raw_presence(event: Value) -> Result<RawEvent, Box<dyn std::error::Error>> {
        match serde_json::from_value::<ZulipEventEnvelope>(event)?.event {
            ZulipEvent::Presence(raw) => Ok(raw),
            other => Err(format!("not a presence event: {other:?}").into()),
        }
    }

    fn seen(active: Option<i64>, idle: Option<i64>) -> UserPresenceDto {
        UserPresenceDto {
            active_timestamp: active,
            idle_timestamp: idle,
        }
    }

    #[test]
    fn simplified_presence_events_parse_and_skip_keys_that_are_not_user_ids()
    -> Result<(), Box<dyn std::error::Error>> {
        let raw = raw_presence(serde_json::json!({
            "id": 1, "type": "presence", "presences": {
                "12": {"active_timestamp": 1_700_000_000, "idle_timestamp": 1_700_000_050},
                "13": {"idle_timestamp": 1_700_000_060},
                "14": {"active_timestamp": null, "idle_timestamp": null},
                "alice@zune.test": {"active_timestamp": 1, "idle_timestamp": 2},
                "-5": {"active_timestamp": 1},
                "15": {"active_timestamp": "soon"},
            }
        }))?;
        let event = raw.parse_presence().ok_or("did not parse")?;
        assert_eq!(event.server_timestamp, None);
        assert_eq!(
            event.entries,
            [
                (12, seen(Some(1_700_000_000), Some(1_700_000_050))),
                (13, seen(None, Some(1_700_000_060))),
                (14, seen(None, None)),
            ]
        );

        let raw = raw_presence(serde_json::json!({
            "id": 2, "type": "presence", "server_timestamp": 1_700_000_100.25, "presences": {}
        }))?;
        let event = raw.parse_presence().ok_or("did not parse")?;
        assert_eq!(event.server_timestamp, Some(1_700_000_100.25));
        assert!(event.entries.is_empty());
        Ok(())
    }

    #[test]
    fn slim_presence_events_keep_the_newest_report_of_any_client()
    -> Result<(), Box<dyn std::error::Error>> {
        let slim = |clients: Value| {
            raw_presence(serde_json::json!({
                "id": 1, "type": "presence", "user_id": 12, "server_timestamp": 1_700_000_100.5,
                "email": "alice@zune.test", "presence": clients
            }))
        };
        let cases = [
            (
                serde_json::json!({
                    "website": {"client": "website", "status": "active", "timestamp": 100},
                    "ZulipMobile": {"client": "ZulipMobile", "status": "active", "timestamp": 90},
                    "ZulipElectron": {"status": "idle", "timestamp": 120},
                    "future": {"status": "asleep", "timestamp": 999},
                    "broken": {"status": "active"},
                }),
                seen(Some(100), Some(120)),
            ),
            (
                serde_json::json!({"website": {"status": "active", "timestamp": 100}}),
                seen(Some(100), Some(100)),
            ),
            (
                serde_json::json!({"website": {"status": "idle", "timestamp": 100}}),
                seen(None, Some(100)),
            ),
        ];
        for (clients, want) in cases {
            let event = slim(clients)?.parse_presence().ok_or("did not parse")?;
            assert_eq!(event.server_timestamp, Some(1_700_000_100.5));
            assert_eq!(event.entries, [(12, want)]);
        }
        for body in [
            serde_json::json!({"id": 1, "type": "presence"}),
            serde_json::json!({"id": 1, "type": "presence", "user_id": 12}),
            serde_json::json!({"id": 1, "type": "presence", "presence": {}}),
            serde_json::json!({"id": 1, "type": "presence", "user_id": "x", "presence": {}}),
        ] {
            assert_eq!(raw_presence(body)?.parse_presence(), None);
        }
        Ok(())
    }

    #[test]
    fn presence_debug_holds_ids_and_times_only() -> Result<(), Box<dyn std::error::Error>> {
        let raw = raw_presence(serde_json::json!({
            "id": 1, "type": "presence", "presences": {
                "12": {"active_timestamp": 100, "idle_timestamp": 200},
                "alice@zune.test": {"active_timestamp": 1},
            }
        }))?;
        let event = raw.parse_presence().ok_or("did not parse")?;
        assert_eq!(
            format!("{event:?}"),
            "PresenceEvent { server_timestamp: None, entries: [(12, Some(100), Some(200))] }"
        );
        assert!(!format!("{raw:?}").contains("alice"));

        let response: UpdatePresenceResponse = serde_json::from_value(serde_json::json!({
            "result": "success", "msg": "", "presence_last_update_id": 7,
            "server_timestamp": 1_700_000_100.5,
            "presences": {"alice@zune.test": {"active_timestamp": 1}, "12": {}}
        }))?;
        assert_eq!(
            format!("{response:?}"),
            "UpdatePresenceResponse { presences_len: 2, presence_last_update_id: Some(7), \
             server_timestamp: Some(1700000100.5) }"
        );
        Ok(())
    }

    #[test]
    fn presence_requests_ask_for_slim_answers() {
        let mut req = UpdatePresenceRequest {
            status: PresenceStatusParam::Active,
            ping_only: false,
            new_user_input: true,
            last_update_id: None,
            history_limit_days: None,
        };
        let text = |form: Vec<(&'static str, String)>| {
            let pairs: Vec<String> = form.iter().map(|(k, v)| format!("{k}={v}")).collect();
            pairs.join("&")
        };
        assert_eq!(
            text(req.to_form()),
            "status=active&ping_only=false&new_user_input=true&slim_presence=true"
        );
        req.status = PresenceStatusParam::Idle;
        req.ping_only = true;
        req.new_user_input = false;
        req.last_update_id = Some(-1);
        req.history_limit_days = Some(14);
        assert_eq!(
            text(req.to_form()),
            "status=idle&ping_only=true&new_user_input=false&slim_presence=true\
             &last_update_id=-1&history_limit_days=14"
        );
    }

    #[test]
    fn register_user_settings_say_whether_the_user_shows_presence() -> Result<(), serde_json::Error>
    {
        let parse = |settings: Value| {
            serde_json::from_value::<RegisterResponse>(serde_json::json!({
                "last_event_id": -1, "user_settings": settings
            }))
        };
        let enabled = |settings: Value| {
            parse(settings).map(|reg| reg.user_settings.and_then(|s| s.presence_enabled))
        };
        for on in [true, false] {
            let settings = serde_json::json!({
                "presence_enabled": on, "email_address_visibility": 1, "timezone": "Etc/Secret"
            });
            assert_eq!(enabled(settings)?, Some(on));
        }
        // Whatever else the server sends, the registration still parses.
        for odd in [
            serde_json::json!(null),
            serde_json::json!("on"),
            serde_json::json!({}),
            serde_json::json!({"presence_enabled": null}),
            serde_json::json!({"presence_enabled": "false"}),
            serde_json::json!({"presence_enabled": 0}),
        ] {
            assert_eq!(enabled(odd.clone())?, None, "{odd}");
        }
        let bare: RegisterResponse =
            serde_json::from_value(serde_json::json!({"last_event_id": -1}))?;
        assert_eq!(bare.user_settings, None);

        let debug = format!(
            "{:?}",
            parse(serde_json::json!({"presence_enabled": false, "timezone": "Etc/Secret"}))?
        );
        assert!(debug.contains("presence_enabled: Some(false)"), "{debug}");
        assert!(!debug.contains("Secret"), "{debug}");
        Ok(())
    }

    #[test]
    fn a_status_form_replaces_text_and_emoji() {
        let form = |status: &UserStatusDto| {
            let pairs = status
                .to_form()
                .into_iter()
                .map(|(k, v)| format!("{k}={v}"));
            pairs.collect::<Vec<_>>().join("&")
        };
        let mut status = UserStatusDto::default();
        // Empty strings clear both.
        assert_eq!(form(&status), "status_text=&emoji_name=");
        status.status_text = "Commuting".to_owned();
        status.emoji_name = "bus".to_owned();
        assert_eq!(form(&status), "status_text=Commuting&emoji_name=bus");
        status.emoji_code = "1f68c".to_owned();
        status.reaction_type = "unicode_emoji".to_owned();
        assert_eq!(
            form(&status),
            "status_text=Commuting&emoji_name=bus&emoji_code=1f68c&reaction_type=unicode_emoji"
        );
    }

    #[test]
    fn register_statuses_parse_and_stay_out_of_debug() -> Result<(), serde_json::Error> {
        let parse = |statuses: Value| {
            serde_json::from_value::<RegisterResponse>(serde_json::json!({
                "last_event_id": -1, "user_status": statuses
            }))
        };
        let reg = parse(serde_json::json!({
            "9": {"status_text": "secret plans", "emoji_name": "car", "emoji_code": "1f697",
                  "reaction_type": "unicode_emoji"},
            "8": {"away": true},
            "7": {"status_text": 5},
            "6": "broken",
        }))?;
        let debug = format!("{reg:?}");
        assert!(debug.contains("user_status_len: Some(3)"), "{debug}");
        assert!(!debug.contains("secret plans"), "{debug}");
        let statuses = reg.user_status.unwrap_or_default();
        let text = |id: &str| statuses.get(id).map(|s| s.status_text.as_str());
        assert_eq!(text("9"), Some("secret plans"));
        assert_eq!(
            (text("8"), text("7"), text("6")),
            (Some(""), Some(""), None)
        );
        for not_a_map in [serde_json::json!([]), serde_json::json!(null)] {
            assert_eq!(parse(not_a_map)?.user_status, None);
        }
        Ok(())
    }

    #[test]
    fn a_status_event_keeps_the_parts_it_leaves_out() -> Result<(), serde_json::Error> {
        let current = UserStatusDto {
            status_text: "lunch".to_owned(),
            emoji_name: "pizza".to_owned(),
            emoji_code: "1f355".to_owned(),
            reaction_type: "unicode_emoji".to_owned(),
        };
        let parse = |mut event: Value| {
            event["id"] = serde_json::json!(1);
            event["type"] = serde_json::json!("user_status");
            serde_json::from_value::<ZulipEvent>(event).map(|event| match event {
                ZulipEvent::UserStatus(raw) => raw.parse_user_status(|_| current.clone()),
                _ => None,
            })
        };
        let text = parse(serde_json::json!({"user_id": 9, "status_text": "back"}))?;
        let expected = UserStatusDto {
            status_text: "back".to_owned(),
            ..current.clone()
        };
        assert_eq!(text, Some((9, expected)));
        let no_emoji = parse(serde_json::json!({"user_id": 9, "emoji_name": ""}))?;
        let expected = UserStatusDto {
            status_text: "lunch".to_owned(),
            ..UserStatusDto::default()
        };
        assert_eq!(no_emoji, Some((9, expected)));
        let away = parse(serde_json::json!({"user_id": 9, "away": true}))?;
        assert_eq!(away, Some((9, current.clone())));
        assert_eq!(parse(serde_json::json!({"status_text": "x"}))?, None);
        Ok(())
    }

    #[test]
    fn only_a_presence_enabled_update_with_a_boolean_is_read() -> Result<(), serde_json::Error> {
        let read = |event: Value| {
            serde_json::from_value::<ZulipEventEnvelope>(event).map(|e| match e.event {
                ZulipEvent::UserSettings(raw) => raw.parse_user_settings_presence_enabled(),
                other => panic!("not a user_settings event: {other:?}"),
            })
        };
        let event = |op: &str, property: &str, value: Value| {
            serde_json::json!({
                "id": 1, "type": "user_settings", "op": op, "property": property, "value": value
            })
        };
        for on in [true, false] {
            let update = event("update", "presence_enabled", serde_json::json!(on));
            assert_eq!(read(update)?, Some(on));
        }
        for other in [
            event("update", "twenty_four_hour_time", serde_json::json!(true)),
            event("add", "presence_enabled", serde_json::json!(true)),
            event("update", "presence_enabled", serde_json::json!("true")),
            event("update", "presence_enabled", serde_json::json!(1)),
            event("update", "presence_enabled", serde_json::json!(null)),
            serde_json::json!({
                "id": 1, "type": "user_settings", "op": "update", "property": "presence_enabled"
            }),
            serde_json::json!({
                "id": 1, "type": "user_settings", "property": "presence_enabled", "value": true
            }),
        ] {
            assert_eq!(read(other.clone())?, None, "{other}");
        }
        Ok(())
    }

    #[test]
    fn presence_responses_parse_with_and_without_presences() -> Result<(), serde_json::Error> {
        let full: UpdatePresenceResponse = serde_json::from_value(serde_json::json!({
            "result": "success", "msg": "", "server_timestamp": 1_700_000_100.5,
            "presence_last_update_id": 1000,
            "presences": {"10": {"active_timestamp": 5, "idle_timestamp": 6}}
        }))?;
        assert_eq!(full.presence_last_update_id, Some(1000));
        assert_eq!(full.server_timestamp, Some(1_700_000_100.5));
        assert_eq!(full.presences.get("10"), Some(&seen(Some(5), Some(6))));
        let ping: UpdatePresenceResponse =
            serde_json::from_value(serde_json::json!({"result": "success", "msg": ""}))?;
        assert_eq!(ping, UpdatePresenceResponse::default());
        Ok(())
    }

    #[test]
    fn register_presence_fields_parse_and_stay_out_of_debug() -> Result<(), serde_json::Error> {
        let bare: RegisterResponse =
            serde_json::from_value(serde_json::json!({"last_event_id": -1}))?;
        assert_eq!(bare.presences, None);
        assert_eq!(bare.server_presence_offline_threshold_seconds, None);
        assert_eq!(bare.server_presence_ping_interval_seconds, None);
        assert_eq!(bare.realm_presence_disabled, None);
        assert_eq!(bare.presence_last_update_id, None);
        assert_eq!(bare.server_timestamp, None);

        let reg: RegisterResponse = serde_json::from_value(serde_json::json!({
            "last_event_id": -1,
            "server_presence_offline_threshold_seconds": 140,
            "server_presence_ping_interval_seconds": 50,
            "realm_presence_disabled": false,
            "presence_last_update_id": 3,
            "server_timestamp": 1_700_000_100.5,
            "presences": {
                "12": {"active_timestamp": 5, "idle_timestamp": 6},
                // The form for clients that do not set `slim_presence`.
                "alice@zune.test": {"aggregated": {"status": "active", "timestamp": 5}},
            },
            "realm_users": [{
                "user_id": 12, "full_name": "Alice", "avatar_url": "/user_avatars/2/secret.png"
            }],
        }))?;
        assert_eq!(reg.server_presence_offline_threshold_seconds, Some(140));
        assert_eq!(reg.server_presence_ping_interval_seconds, Some(50));
        assert_eq!(reg.realm_presence_disabled, Some(false));
        assert_eq!(reg.presence_last_update_id, Some(3));
        assert_eq!(reg.server_timestamp, Some(1_700_000_100.5));
        let presences = reg.presences.clone().unwrap_or_default();
        assert_eq!(presences.get("12"), Some(&seen(Some(5), Some(6))));
        let debug = format!("{reg:?}");
        assert!(debug.contains("presences_len: Some(2)"), "{debug}");
        assert!(debug.contains("has_avatar: true"), "{debug}");
        for secret in ["alice@", "user_avatars", "secret.png"] {
            assert!(!debug.contains(secret), "{secret} in {debug}");
        }
        Ok(())
    }

    #[test]
    fn avatar_urls_stay_out_of_realm_user_debug() {
        let update = RealmUserUpdate {
            user_id: 12,
            full_name: None,
            avatar_url: Some(Some("/user_avatars/2/secret.png".to_owned())),
            avatar_source: Some("U".to_owned()),
            is_active: None,
        };
        let debug = format!("{:?}", RealmUserEvent::Update(update));
        assert!(debug.contains("has_avatar: Some(true)"), "{debug}");
        assert!(!debug.contains("secret"), "{debug}");
    }

    #[test]
    fn malformed_presence_values_do_not_fail_the_response() -> Result<(), serde_json::Error> {
        let register = |presence: Value| {
            let mut raw = serde_json::json!({"last_event_id": -1, "queue_id": "q"});
            if let (Some(raw), Value::Object(presence)) = (raw.as_object_mut(), presence) {
                raw.extend(presence);
            }
            serde_json::from_value::<RegisterResponse>(raw)
        };
        let presences = serde_json::json!({
            "8": {"active_timestamp": 1.5},
            "9": null,
            "10": {"active_timestamp": 5, "idle_timestamp": 6},
        });
        let kept = BTreeMap::from([("10".to_owned(), seen(Some(5), Some(6)))]);
        let reg = register(serde_json::json!({"presences": presences.clone()}))?;
        assert_eq!(
            (reg.queue_id.as_str(), reg.presences),
            ("q", Some(kept.clone()))
        );
        for not_a_map in [Value::Null, 7.into(), serde_json::json!([])] {
            let reg = register(serde_json::json!({"presences": not_a_map.clone()}))?;
            assert_eq!(reg.presences, None, "{not_a_map}");
            let resp: UpdatePresenceResponse =
                serde_json::from_value(serde_json::json!({"presences": not_a_map}))?;
            assert_eq!(resp, UpdatePresenceResponse::default());
        }
        let resp: UpdatePresenceResponse = serde_json::from_value(serde_json::json!({
            "presences": presences, "presence_last_update_id": 1.5, "server_timestamp": "now",
        }))?;
        assert_eq!(resp.presences, kept);
        assert_eq!(resp.presence_last_update_id, None);
        assert_eq!(resp.server_timestamp, None);

        let reg = register(serde_json::json!({
            "server_presence_offline_threshold_seconds": -1,
            "server_presence_ping_interval_seconds": 1.5,
            "realm_presence_disabled": "no",
            "presence_last_update_id": 1.5,
            "server_timestamp": [],
        }))?;
        assert_eq!(reg, register(serde_json::json!({}))?);
        Ok(())
    }

    const ICON: &str = "/user_avatars/2/realm/icon.png?version=3";

    #[test]
    fn the_organization_icon_parses_and_its_url_stays_out_of_debug() -> Result<(), serde_json::Error>
    {
        let register = |icon: Value, source: Value| {
            serde_json::from_value::<RegisterResponse>(serde_json::json!({
                "last_event_id": -1, "realm_icon_url": icon, "realm_icon_source": source,
            }))
        };
        let reg = register(ICON.into(), "U".into())?;
        assert_eq!(reg.realm_icon_url.as_deref(), Some(ICON));
        assert_eq!(reg.realm_icon_source.as_deref(), Some("U"));
        let debug = format!("{reg:?}");
        assert!(debug.contains("has_realm_icon: true"), "{debug}");
        assert!(!debug.contains("icon.png"), "{debug}");
        let bad = register(5.into(), 5.into())?;
        assert_eq!((bad.realm_icon_url, bad.realm_icon_source), (None, None));

        let settings = |icon: Value| {
            serde_json::from_value::<ServerSettings>(serde_json::json!({
                "realm_url": "https://chat.zune.test", "realm_icon": icon,
            }))
        };
        let with_icon = settings(ICON.into())?;
        assert_eq!(with_icon.realm_icon.as_deref(), Some(ICON));
        let debug = format!("{with_icon:?}");
        assert!(debug.contains("has_realm_icon: true"), "{debug}");
        assert!(!debug.contains("icon.png"), "{debug}");
        assert_eq!(settings(false.into())?.realm_icon, None);
        Ok(())
    }

    #[test]
    fn realm_events_give_the_icon_only_for_an_icon_change() -> Result<(), serde_json::Error> {
        let parse = |body: Value| {
            serde_json::from_value::<RawEvent>(body).map(|raw| raw.parse_realm_icon())
        };
        let update = parse(serde_json::json!({
            "type": "realm", "op": "update_dict", "property": "icon",
            "data": {"icon_url": ICON, "icon_source": "U"},
        }))?;
        assert_eq!(
            update,
            Some(RealmIconUpdate {
                icon_url: ICON.to_owned(),
                icon_source: "U".to_owned(),
            })
        );
        let debug = format!("{update:?}");
        assert!(debug.contains("has_url: true"), "{debug}");
        assert!(debug.contains(r#"icon_source: "U""#), "{debug}");
        assert!(!debug.contains("icon.png"), "{debug}");
        for other in [
            serde_json::json!({"op": "update_dict", "property": "logo",
                "data": {"icon_url": ICON, "icon_source": "U"}}),
            serde_json::json!({"op": "update", "property": "icon",
                "data": {"icon_url": ICON, "icon_source": "U"}}),
            serde_json::json!({"op": "update_dict", "property": "icon", "data": {}}),
            serde_json::json!({"op": "update_dict", "property": "icon"}),
            serde_json::json!({"op": "update", "property": "name", "value": "Zune"}),
        ] {
            assert_eq!(parse(other.clone())?, None, "{other}");
        }
        Ok(())
    }

    #[test]
    fn avatar_changes_disabled_is_read_from_register_and_realm_events()
    -> Result<(), serde_json::Error> {
        for (sent, read) in [
            (serde_json::json!(true), Some(true)),
            (serde_json::json!(false), Some(false)),
            (serde_json::json!("yes"), None),
            (Value::Null, None),
        ] {
            let reg: RegisterResponse = serde_json::from_value(serde_json::json!({
                "last_event_id": -1, "realm_avatar_changes_disabled": sent,
            }))?;
            assert_eq!(reg.realm_avatar_changes_disabled, read, "{sent}");
            let debug = format!("{reg:?}");
            let shown = format!("realm_avatar_changes_disabled: {read:?}");
            assert!(debug.contains(&shown), "{debug}");
        }
        for (body, read) in [
            (
                serde_json::json!({"op": "update", "property": "avatar_changes_disabled",
                    "value": true}),
                Some(true),
            ),
            (
                serde_json::json!({"op": "update_dict", "property": "default",
                    "data": {"avatar_changes_disabled": false}}),
                Some(false),
            ),
            (
                serde_json::json!({"op": "update", "property": "name_changes_disabled",
                    "value": true}),
                None,
            ),
            (
                serde_json::json!({"op": "update", "property": "avatar_changes_disabled",
                    "value": "yes"}),
                None,
            ),
            (
                serde_json::json!({"op": "update_dict", "property": "icon",
                    "data": {"icon_url": ICON, "icon_source": "U"}}),
                None,
            ),
            (serde_json::json!({"op": "deactivated"}), None),
        ] {
            let raw: RawEvent = serde_json::from_value(body.clone())?;
            assert_eq!(raw.parse_realm_avatar_changes_disabled(), read, "{body}");
        }
        Ok(())
    }

    #[test]
    fn avatar_response_debug_hides_the_url() -> Result<(), serde_json::Error> {
        let response: AvatarResponse = serde_json::from_str(
            r#"{"result":"success","msg":"","avatar_url":"/user_avatars/2/secret.png"}"#,
        )?;
        assert_eq!(
            response.avatar_url.as_deref(),
            Some("/user_avatars/2/secret.png")
        );
        assert_eq!(
            format!("{response:?}"),
            "AvatarResponse { has_avatar: true }"
        );
        let generated: AvatarResponse = serde_json::from_str(r#"{"avatar_url":null}"#)?;
        assert_eq!(generated.avatar_url, None);
        Ok(())
    }

    #[test]
    fn piluz_register_request_filters_events_and_omits_subscribers() {
        let form: BTreeMap<_, _> = RegisterRequest::piluz().to_form().into_iter().collect();
        assert_eq!(
            form.get("include_subscribers").map(String::as_str),
            Some("false")
        );
        let events: Vec<String> = serde_json::from_str(&form["event_types"]).unwrap_or_default();
        let fetch: Vec<String> =
            serde_json::from_str(&form["fetch_event_types"]).unwrap_or_default();
        assert!(events.contains(&"message".to_owned()));
        assert!(events.contains(&"presence".to_owned()));
        assert!(events.contains(&"user_settings".to_owned()));
        assert!(events.contains(&"user_status".to_owned()));
        assert!(events.contains(&"restart".to_owned()));
        assert!(!events.contains(&"alert_words".to_owned()));
        assert!(!events.contains(&"drafts".to_owned()));
        assert!(fetch.contains(&"message".to_owned()));
        assert!(fetch.contains(&"subscription".to_owned()));
        assert!(fetch.contains(&"recent_private_conversations".to_owned()));
        assert!(fetch.contains(&"starred_messages".to_owned()));
        assert!(!fetch.contains(&"realm_domains".to_owned()));
        assert!(!fetch.contains(&"restart".to_owned()));
    }

    #[test]
    fn channel_descriptions_stay_out_of_debug() -> Result<(), serde_json::Error> {
        let channel: SubscriptionDto = serde_json::from_value(serde_json::json!({
            "stream_id": 5, "name": "ops", "description": "Secret plans", "invite_only": true,
        }))?;
        assert_eq!(channel.description, "Secret plans");
        assert!(channel.invite_only);
        let debug = format!("{channel:?}");
        assert!(debug.contains("description_len: 12"), "{debug}");
        assert!(!debug.contains("Secret plans"), "{debug}");
        let odd: SubscriptionDto = serde_json::from_value(serde_json::json!({
            "stream_id": 5, "name": "ops", "description": null, "invite_only": "no",
        }))?;
        assert_eq!((odd.description.as_str(), odd.invite_only), ("", false));
        Ok(())
    }
}
