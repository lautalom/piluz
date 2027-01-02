//! The UI projection of the model.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use rune::{ColorScheme, Pixels, TextEdit, VisibleRows};
use rune_i18n::TimeZone;
use zmodel::{
    AccountId, AccountState, ActiveView, AppState, ChannelId, ConnectionState, ConversationKey,
    DmPreview, DraftKey, MessageId, MessageView, OutboxError, OutboxState, PresenceStatus,
    RedactedDraftKey, TopicStart, UiAction, UserId, VisibilityPolicy, WidgetView,
    dm_preview_snippet, feed_conversation_key, parse_search_query,
};
use zrender::{Block, Inline, RenderDoc};

use crate::channel_browser::{BrowseChannelRow, project_channels};
use crate::channel_view::topic_key;
use crate::composer::{ComposerMode, ComposerState, EditBoxState, EmojiPickerState};
use crate::dm_picker::DmPickerUser;
use crate::emoji::EmojiEntry;
use crate::i18n::{self, DEFAULT_LOCALE, Tr, t};
use crate::intent::{FrameCommands, HostIntent, SsoIntent};
#[cfg(any(debug_assertions, test, feature = "scenes"))]
use crate::mcp_status::McpBarVariant;
use crate::mcp_status::{McpClientStatus, default_mcp_binary_path};
#[cfg(test)]
use crate::media::MEDIA_DIMENSIONS_CAP;
pub use crate::media::{MEDIA_BYTE_CAP, MediaPlaceholder, MediaSlot, ViewMediaStore};
use crate::overlay::ActiveOverlay;
use crate::own_status::StatusEditor;
use crate::pane_resize::PaneDrag;
use crate::profile::ProfileView;
use crate::render_doc::{INLINE_IMAGE_MAX, LINK_THUMB, UNKNOWN_IMAGE, fit_within};
use crate::settings::SettingsSection;
use crate::settings_resize::{DialogDrag, DialogSize};
use crate::theme::IMAGE_MAX;

/// Topics the sidebar lists per Channel at most, most recent first, and the open one when it is
/// older. Its filter searches and lists the others, too.
pub const SIDEBAR_TOPIC_CAP: usize = 50;

/// Topics the sidebar lists per Channel until the user asks for all of them. The open one is
/// listed as well when it is older.
pub const SIDEBAR_TOPIC_PREVIEW: usize = 5;

/// With more rows than this under its button, a long sidebar list can be folded from its end too.
pub(crate) const SIDEBAR_FOLD_AT_END: usize = 10;

/// People listed in the sidebar.
pub const SIDEBAR_PEOPLE_CAP: usize = 50;

/// How many of them it lists until the user asks for more.
pub const SIDEBAR_PEOPLE_PREVIEW: usize = 10;

/// People listed under the Direct Messages in the Inbox.
pub const DM_INBOX_PEOPLE_CAP: usize = 30;

/// How many recent Direct Messages the Inbox lists at first, before the user expands the list.
pub const DM_INBOX_PREVIEW: usize = 6;

/// How many more Direct Messages each "Show more" click adds in the Inbox.
pub const DM_INBOX_PAGE: usize = 40;

pub use zmodel::{
    AvatarCharacter, AvatarColor, AvatarShape, BackgroundError, BackgroundStrength,
    BackgroundStyle, ChannelIndicatorStyle, ChannelMarker, FONT_SIZE_DEFAULT, FONT_SIZE_MAX,
    FONT_SIZE_MIN, FONT_SIZE_STEP, PresetAvatar, SIDEBAR_SECTION_FONT_SIZE_DEFAULT,
    SIDEBAR_SECTION_FONT_SIZE_MAX, SIDEBAR_SECTION_FONT_SIZE_MIN, SIDEBAR_SECTION_FONT_SIZE_STEP,
    ThemeMode, ThemePreset, UpdateFrequency, UpdateMode, UserPreferences,
};

/// How many Direct Message rows of the Inbox load an avatar, from the top of the list. The rest
/// draw initials.
pub const DM_INBOX_RECENT_AVATAR_CAP: usize = 40;

/// Gives the views access to the [`PiluzViewState`] inside whatever state type the window runs
/// on, so [`crate::view`] works with `AppSpec<PiluzViewState>` and with a larger app host alike.
pub trait HasViewState: 'static {
    fn view_state(&self) -> &PiluzViewState;
    fn view_state_mut(&mut self) -> &mut PiluzViewState;

    /// Called from the message list when visible rows queued new unread messages in
    /// [`PiluzViewState::pending_seen_messages`]. This runs during a frame, after the host's
    /// poll for that round, so a host that debounces marking them read should take them here
    /// and arm its own timer; an idle window may not poll again until something wakes it.
    fn on_seen_messages_queued(&mut self) {}

    /// Called from the message list when an image dropped for [`MEDIA_BYTE_CAP`] is wanted
    /// again because its message came on screen. Scrolling alone runs no poll, so a host should
    /// request [`PiluzViewState::referenced_media_urls`] soon after.
    fn on_media_needed(&mut self) {}

    /// Called from the view of a Channel when Topics came on screen that lack their first message.
    /// Scrolling alone runs no poll, so a host should soon pass
    /// [`PiluzViewState::topic_starts_wanted`] to the model.
    fn on_topics_shown(&mut self) {}
}

impl HasViewState for PiluzViewState {
    fn view_state(&self) -> &PiluzViewState {
        self
    }

    fn view_state_mut(&mut self) -> &mut PiluzViewState {
        self
    }
}

/// One Organization in the Org Switcher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrgRailItem {
    pub account_id: AccountId,
    pub initials: String,
    pub name: String,
    pub active: bool,
    pub unread: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopicRow {
    pub name: String,
    pub unread: usize,
    pub muted: bool,
    pub active: bool,
    pub has_unsent: bool,
}

/// What the view of a Channel shows under a Topic's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowStart {
    /// The first message is not here yet.
    Unknown,
    /// The first message, by index into [`ConversationView::messages`].
    Message(usize),
    /// The Topic has no messages.
    Empty,
    /// The first message could not be loaded.
    Failed,
}

/// A Topic in the view of its Channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelTopicRow {
    pub topic: String,
    /// 0 in a muted Topic.
    pub unread: usize,
    pub muted: bool,
    pub start: RowStart,
    /// The first message has to be fetched once the Topic is on screen.
    pub needs_start: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelRow {
    pub id: ChannelId,
    pub name: String,
    pub unread: usize,
    pub muted: bool,
    /// The Channel colour as Zulip sends it, normally `#rrggbb`.
    pub color: Option<String>,
    /// False when the user collapsed the Channel's Topic list.
    pub expanded: bool,
    /// All that are loaded, most recent first.
    pub topics: Vec<TopicRow>,
}

/// One Direct Message Conversation. `Debug` omits the participants' names, the avatar's URL, and
/// the preview.
#[derive(Clone, PartialEq, Eq)]
pub struct DmRow {
    pub key: ConversationKey,
    pub label: String,
    pub unread: usize,
    pub active: bool,
    /// Drawn while there is no avatar.
    pub initials: String,
    /// The other user's avatar, or the current user's in a self-DM. `None` in a group.
    pub avatar_url: Option<String>,
    /// More than one other user takes part.
    pub is_group: bool,
    /// Whether the other user is around. `None` in a group, and while the Organization has
    /// presence turned off.
    pub presence: Option<PresenceStatus>,
    /// The newest message on one line, after "You: " or, in a group, its sender's name. `None`
    /// until one is loaded and for a message without text.
    pub preview_text: Option<String>,
    /// `preview_text` without the name before it, which the Inbox's search reads.
    pub preview_snippet: Option<String>,
    /// When the newest message was sent, in Unix seconds.
    pub last_timestamp: Option<i64>,
    /// The latest known message ID in this Conversation, for mark-unread and delete-latest actions.
    pub max_message_id: MessageId,
    /// Sender of the latest preview message, if loaded.
    pub last_sender_id: Option<UserId>,
    pub has_unsent: bool,
    /// Local-only Inbox state flags.
    pub pinned: bool,
    pub archived: bool,
    pub muted: bool,
}

impl fmt::Debug for DmRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DmRow")
            .field("unread", &self.unread)
            .field("active", &self.active)
            .field("is_group", &self.is_group)
            .field("presence", &self.presence)
            .field("has_avatar", &self.avatar_url.is_some())
            .field("has_preview", &self.preview_text.is_some())
            .field("last_timestamp", &self.last_timestamp)
            .field("has_unsent", &self.has_unsent)
            .field("pinned", &self.pinned)
            .field("archived", &self.archived)
            .field("muted", &self.muted)
            .finish_non_exhaustive()
    }
}

/// One person in the sidebar's PEOPLE section or the Inbox. `Debug` omits the name and the
/// avatar's URL.
#[derive(Clone, PartialEq, Eq)]
pub struct PersonRow {
    pub id: UserId,
    /// The name as lists show it: "(you)" follows the current user's.
    pub full_name: String,
    /// The user ID, as in `(#123)`, when more than one person has this name. Drawn after the name
    /// and never cut short.
    pub disambiguator: Option<String>,
    /// Drawn while there is no avatar.
    pub initials: String,
    pub avatar_url: Option<String>,
    pub presence: PresenceStatus,
    /// The Direct Message Conversation with this person alone.
    pub dm_key: ConversationKey,
    /// Unread messages in that Conversation.
    pub unread: usize,
    /// That Conversation is open.
    pub active: bool,
    pub has_unsent: bool,
}

impl PersonRow {
    /// The name and the disambiguator, for the row's accessible name.
    pub fn label(&self) -> String {
        label_with_id(&self.full_name, self.disambiguator.as_deref())
    }
}

/// `name`, followed by `disambiguator` when there is one.
pub(crate) fn label_with_id(name: &str, disambiguator: Option<&str>) -> String {
    match disambiguator {
        Some(id) => format!("{name} {id}"),
        None => name.to_owned(),
    }
}

impl fmt::Debug for PersonRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PersonRow")
            .field("id", &self.id)
            .field("presence", &self.presence)
            .field("has_avatar", &self.avatar_url.is_some())
            .field("unread", &self.unread)
            .field("active", &self.active)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SidebarView {
    pub organization_name: String,
    pub channels: Vec<ChannelRow>,
    pub direct_messages: Vec<DmRow>,
    /// Unread Direct Messages, for the Inbox badge.
    pub dm_unread: usize,
    /// Unread messages outside muted Topics and Channels, for the Unread badge.
    pub unread_count: usize,
    /// Active people, bots left out: online first, then idle, then offline, where those with a
    /// recent Direct Message lead. At most [`SIDEBAR_PEOPLE_CAP`]. The one whose Direct
    /// Message is open is never left out: they take the last row when they rank below it.
    pub people: Vec<PersonRow>,
    /// How many people `people` was cut from.
    pub total_people: usize,
    /// The Organization has presence turned off, so nobody's status is known.
    pub presence_disabled: bool,
    /// Unread mentions, for the Mentions badge.
    pub mention_count: usize,
    /// Starred messages, for the Starred badge.
    pub starred_count: usize,
    /// The Topic list of some Channel could not be loaded.
    pub topics_failed: bool,
}

/// One Conversation in the Unread view. `Debug` omits the label, which holds the
/// Topic name or the Direct Message participants.
#[derive(Clone, PartialEq, Eq)]
pub struct UnreadRow {
    pub conversation: ConversationKey,
    /// `#channel › topic` with the Topic's display casing, or the Direct Message label.
    pub label: String,
    pub unread: usize,
    /// A direct or group mention of the user among the unread messages.
    pub has_mention: bool,
    /// A channel or topic wildcard mention among the unread messages.
    pub has_wildcard_mention: bool,
}

impl fmt::Debug for UnreadRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self.conversation {
            ConversationKey::ChannelTopic { .. } => "ChannelTopic",
            ConversationKey::DirectMessage(_) => "DirectMessage",
        };
        f.debug_struct("UnreadRow")
            .field("kind", &kind)
            .field("label_len", &self.label.len())
            .field("unread", &self.unread)
            .field("has_mention", &self.has_mention)
            .field("has_wildcard_mention", &self.has_wildcard_mention)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct DraftRow {
    pub key: DraftKey,
    pub label: String,
    pub snippet: String,
}

impl fmt::Debug for DraftRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DraftRow")
            .field("key", &RedactedDraftKey(&self.key))
            .field("label_len", &self.label.len())
            .field("snippet_len", &self.snippet.len())
            .finish()
    }
}

/// One emoji under a message: how many users reacted with it and whether the current user
/// is one of them. `Debug` prints only whether there is an image, never its URL.
#[derive(Clone, PartialEq, Eq)]
pub struct ReactionPill {
    pub emoji_name: String,
    pub emoji_code: String,
    pub reaction_type: String,
    /// The absolute image URL of a custom emoji, whether or not the emoji is still active.
    pub image_url: Option<String>,
    pub count: usize,
    pub reacted_by_me: bool,
    pub reactors: String,
}

impl fmt::Debug for ReactionPill {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReactionPill")
            .field("emoji_name", &self.emoji_name)
            .field("emoji_code", &self.emoji_code)
            .field("reaction_type", &self.reaction_type)
            .field("has_image", &self.image_url.is_some())
            .field("count", &self.count)
            .field("reacted_by_me", &self.reacted_by_me)
            .finish()
    }
}

/// Where a row of an all-Organizations search comes from. `Debug` omits the Organization's label,
/// which can hold the user's name.
#[derive(Clone, PartialEq, Eq)]
pub struct HitOrigin {
    pub account: AccountId,
    /// The Organization as the row names it.
    pub organization: String,
    /// The signed-in user of that Account.
    pub user: Option<UserId>,
    /// The Account is not the active one. Such a row is read-only and loads no images: actions,
    /// message IDs, and image URLs without an Account mean the active one's.
    pub foreign: bool,
}

impl fmt::Debug for HitOrigin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HitOrigin")
            .field("account", &self.account)
            .field("user", &self.user)
            .field("foreign", &self.foreign)
            .finish_non_exhaustive()
    }
}

/// One message in the Conversation pane. `Debug` omits the sender name, body, widget text,
/// and reaction emoji.
#[derive(Clone)]
pub struct MessageRow {
    pub id: MessageId,
    pub sender_id: UserId,
    /// Sent by the current user.
    pub is_mine: bool,
    pub sender: String,
    pub timestamp: i64,
    pub body: Arc<RenderDoc>,
    pub widget: Option<WidgetView>,
    /// Seconds since the epoch of the last content edit; `None` if never edited.
    pub last_edit_timestamp: Option<i64>,
    /// In the model's `(reaction_type, emoji_code)` order.
    pub reactions: Vec<ReactionPill>,
    pub starred: bool,
    pub unread: bool,
    /// The Conversation the message belongs to; feed views show it above the message.
    pub conversation: ConversationKey,
    /// `#channel › topic` or the Direct Message label, after the Organization's name and ` · ` in
    /// an all-Organizations search.
    pub conversation_label: String,
    /// Set in an all-Organizations search only.
    pub origin: Option<HitOrigin>,
}

impl PartialEq for MessageRow {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.sender_id == other.sender_id
            && self.is_mine == other.is_mine
            && self.sender == other.sender
            && self.timestamp == other.timestamp
            && (Arc::ptr_eq(&self.body, &other.body) || self.body == other.body)
            && self.widget == other.widget
            && self.last_edit_timestamp == other.last_edit_timestamp
            && self.reactions == other.reactions
            && self.starred == other.starred
            && self.unread == other.unread
            && self.conversation == other.conversation
            && self.conversation_label == other.conversation_label
            && self.origin == other.origin
    }
}

impl Eq for MessageRow {}

impl MessageRow {
    /// Whether the message belongs to another Account than the active one.
    pub fn is_foreign(&self) -> bool {
        self.origin.as_ref().is_some_and(|o| o.foreign)
    }

    /// Whether this row shows the active Account's message `id`.
    pub(crate) fn is_own(&self, id: MessageId) -> bool {
        self.id == id && !self.is_foreign()
    }

    /// What stays the same about a row when the list around it changes: its message ID and, in an
    /// all-Organizations search, its Account.
    fn identity(&self) -> (MessageId, Option<&AccountId>) {
        (self.id, self.origin.as_ref().map(|o| &o.account))
    }

    /// The key of the row in the message list.
    pub(crate) fn list_key(&self) -> String {
        match self.origin.as_ref().filter(|o| o.foreign) {
            Some(origin) => format!("m{}@{}", self.id.0, origin.account.0),
            None => format!("m{}", self.id.0),
        }
    }

    /// The action that opens the row's Conversation, in its own Organization.
    pub(crate) fn open_action(&self) -> UiAction {
        let conversation = self.conversation.clone();
        match &self.origin {
            Some(origin) => UiAction::OpenCrossOrgConversation {
                account: origin.account.clone(),
                conversation,
            },
            None => UiAction::OpenConversation(conversation),
        }
    }
}

impl fmt::Debug for MessageRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MessageRow")
            .field("id", &self.id)
            .field("is_mine", &self.is_mine)
            .field("timestamp", &self.timestamp)
            .field("has_edited", &self.last_edit_timestamp.is_some())
            .field("blocks", &self.body.blocks.len())
            .field("has_widget", &self.widget.is_some())
            .field("reactions", &self.reactions.len())
            .field("starred", &self.starred)
            .field("unread", &self.unread)
            .field("origin", &self.origin)
            .finish_non_exhaustive()
    }
}

/// What the row of a message on its way says about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutboxStatus {
    Sending,
    /// Waits for the connection.
    Queued,
    /// The server is asked whether it has the message.
    Checking,
    /// The server has it. The row stays until the message takes its place.
    Sent,
    /// The server did not answer for a while. Retry cannot send the message twice.
    NoAnswer,
    /// The server may have it. Retry can send it twice.
    MaybeSent,
    /// The server refused it. Holds the HTTP error.
    Refused(String),
}

impl OutboxStatus {
    fn of(state: &OutboxState, connection: ConnectionState) -> Self {
        match state {
            OutboxState::Queued | OutboxState::Unconfirmed
                if connection != ConnectionState::Connected =>
            {
                Self::Queued
            }
            OutboxState::Queued | OutboxState::Sending { .. } => Self::Sending,
            OutboxState::Unconfirmed => Self::Checking,
            OutboxState::Sent(_) => Self::Sent,
            OutboxState::Failed { error, retryable } => match error {
                OutboxError::Refused(error) => Self::Refused(error.clone()),
                OutboxError::MaybeDelivered if *retryable => Self::NoAnswer,
                OutboxError::MaybeDelivered => Self::MaybeSent,
            },
        }
    }

    fn is_unsent(&self) -> bool {
        !matches!(self, Self::Sending | Self::Sent)
    }

    /// Whether the message waits for the user to decide.
    pub fn is_failed(&self) -> bool {
        matches!(self, Self::NoAnswer | Self::MaybeSent | Self::Refused(_))
    }
}

/// A message of the open Conversation that the user submitted and the server has not confirmed.
/// `Debug` omits its text.
#[derive(Clone, PartialEq, Eq)]
pub struct OutboxRow {
    pub local_id: String,
    /// The user's own name.
    pub sender: String,
    /// The Markdown source.
    pub text: String,
    /// Unix time of the submission, in seconds.
    pub timestamp: i64,
    pub status: OutboxStatus,
    pub can_cancel: bool,
}

impl OutboxRow {
    /// The key of the row in the message list.
    pub(crate) fn list_key(&self) -> String {
        format!("echo-{}", self.local_id)
    }
}

impl ChannelTopicRow {
    /// The index of the first message in [`ConversationView::messages`].
    fn message(&self) -> Option<usize> {
        match self.start {
            RowStart::Message(at) => Some(at),
            _ => None,
        }
    }
}

impl fmt::Debug for OutboxRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OutboxRow")
            .field("local_id", &self.local_id)
            .field("text_len", &self.text.len())
            .field("timestamp", &self.timestamp)
            .field("status", &self.status)
            .field("can_cancel", &self.can_cancel)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConversationView {
    pub key: Option<ConversationKey>,
    pub title: String,
    /// In the view of a Channel, the first messages of its Topics that are loaded, in the order of
    /// `topics`.
    pub messages: Vec<MessageRow>,
    /// The Topics of the Channel whose view is open, the one with the newest message first.
    pub topics: Vec<ChannelTopicRow>,
    /// The Topic list of that Channel is loaded, so without `topics` it has none.
    pub topics_known: bool,
    /// The messages on their way, shown after `messages`. Empty while the newest messages are not
    /// in the list.
    pub outbox: Vec<OutboxRow>,
    /// "Iago is typing…" and similar, or `None` when nobody else is typing here.
    pub typing_label: Option<String>,
    /// Unread messages in the open Conversation or Channel; 0 in the other views.
    pub unread: usize,
    /// The open Channel Topic is muted, by its own policy or its Channel's.
    pub topic_muted: bool,
    /// The open Channel Topic's Channel is muted.
    pub channel_muted: bool,
    /// The open Conversation may have messages older than the first one in the list.
    pub has_older: bool,
    /// The first message of the open Conversation is loaded, so without messages it is empty, and
    /// not still loading.
    pub found_oldest: bool,
    /// Paging back dropped the newest messages from the list, so new ones do not show.
    pub detached: bool,
    /// Messages of the open Conversation or feed could not be loaded.
    pub load_failed: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatusView {
    pub connection: ConnectionState,
    pub has_accounts: bool,
    pub total_unread: usize,
}

impl StatusView {
    /// The connection status in English.
    pub fn label(&self) -> String {
        self.label_in(DEFAULT_LOCALE)
    }

    /// The connection status in `locale`, or English when the catalog has no such locale.
    pub fn label_in(&self, locale: &str) -> String {
        self.label_tr(Tr::new(locale))
    }

    pub(crate) fn label_tr(&self, tr: Tr) -> String {
        if !self.has_accounts {
            return t!(tr, "status.no_org").to_owned();
        }
        match self.connection {
            ConnectionState::Offline => t!(tr, "status.offline").to_owned(),
            ConnectionState::Connecting => t!(tr, "status.connecting").to_owned(),
            ConnectionState::Connected => t!(tr, "status.connected").to_owned(),
            ConnectionState::Backoff { retry_in_ms, .. } => {
                t!(tr, "status.backoff", seconds = retry_in_ms.div_ceil(1000))
            }
        }
    }
}

/// A URL as `Debug` may print it: the scheme and host, without userinfo, path, query, or
/// fragment, followed by `/…` when anything was cut. Server, login, and release-note URLs can
/// carry pasted credentials or one-time tokens in any of those parts. Anything that does not
/// parse as `scheme://host[:port]` prints as `[REDACTED]`.
pub(crate) struct DebugUrl<'a>(pub(crate) &'a str);

/// Whether `host` is a DNS name or IPv4 address with an optional `:port`, or a bracketed IPv6
/// literal with an optional `:port`. A colon anywhere else (`user:secret`) fails.
fn host_ok(host: &str) -> bool {
    let port_ok =
        |port: &str| (1..=5).contains(&port.len()) && port.bytes().all(|b| b.is_ascii_digit());
    if let Some(rest) = host.strip_prefix('[') {
        let Some((addr, after)) = rest.split_once(']') else {
            return false;
        };
        let addr_ok = !addr.is_empty()
            && addr
                .chars()
                .all(|c| c.is_ascii_hexdigit() || matches!(c, ':' | '.'));
        let after_ok = after.is_empty() || after.strip_prefix(':').is_some_and(port_ok);
        return addr_ok && after_ok;
    }
    let (name, port) = match host.split_once(':') {
        Some((name, port)) => (name, Some(port)),
        None => (host, None),
    };
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.'))
        && port.is_none_or(port_ok)
}

impl fmt::Debug for DebugUrl<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let url = self.0.trim();
        let Some((scheme, rest)) = url.split_once("://") else {
            return f.write_str(if url.is_empty() {
                "\"\""
            } else {
                "\"[REDACTED]\""
            });
        };
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let host = authority.rsplit('@').next().unwrap_or("");
        let scheme_ok = !scheme.is_empty()
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '+'));
        if !scheme_ok || !host_ok(host) {
            return f.write_str("\"[REDACTED]\"");
        }
        // A lone trailing slash hides nothing and prints as itself.
        let tail = &rest[authority.len()..];
        let cut = authority.len() > host.len() || !(tail.is_empty() || tail == "/");
        let tail = if cut { "/…" } else { tail };
        write!(f, "\"{scheme}://{host}{tail}\"")
    }
}

/// `url` trimmed, without trailing slashes, in ASCII lowercase, and with `https://` in front when it
/// names no scheme: the form "Check server" results are matched against. A blank `url` stays blank.
pub fn normalize_server_url(url: &str) -> String {
    let url = url.trim().trim_end_matches('/').to_ascii_lowercase();
    if url.is_empty() || url.contains("://") {
        url
    } else {
        format!("https://{url}")
    }
}

/// `text` without `scheme` in front of it, in any letter case.
pub(crate) fn strip_scheme<'a>(text: &'a str, scheme: &str) -> Option<&'a str> {
    let (start, rest) = text.split_at_checked(scheme.len())?;
    start.eq_ignore_ascii_case(scheme).then_some(rest)
}

/// Whether a server URL as typed brings its own `http://` or `https://`.
pub(crate) fn has_web_scheme(text: &str) -> bool {
    let text = text.trim_start();
    ["http://", "https://"]
        .iter()
        .any(|scheme| strip_scheme(text, scheme).is_some())
}

/// `realm_url` as the server URL field shows it: without the `https://` that the field draws in
/// front of its text, and without trailing slashes. Any other scheme stays.
pub(crate) fn display_realm_for_input(realm_url: &str) -> String {
    let url = realm_url.trim().trim_end_matches('/');
    strip_scheme(url, "https://").unwrap_or(url).to_owned()
}

/// Why an Account cannot connect until the user signs in again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignInReason {
    /// The server refused the saved API key.
    AuthRejected,
    /// The keychain has no sign-in for the Account, or none that a client can be built from.
    MissingCredentials,
    /// The keychain could not be read, or what it holds is not a sign-in.
    KeychainError,
}

/// An Account that waits for the user to sign in again.
#[derive(Clone, PartialEq, Eq)]
pub struct SignInPrompt {
    pub realm_url: String,
    pub reason: SignInReason,
}

impl fmt::Debug for SignInPrompt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignInPrompt")
            .field("realm_url", &DebugUrl(&self.realm_url))
            .field("reason", &self.reason)
            .finish()
    }
}

/// One browser sign-in method the server offers, as `app` found it. `Debug` prints the login
/// URL's scheme and host only.
#[derive(Clone, PartialEq, Eq)]
pub struct SsoMethodItem {
    /// The server's identifier for the method, such as `github` or `saml:okta`.
    pub name: String,
    /// What the button says, such as "GitHub".
    pub display_name: String,
    pub login_url: String,
}

impl fmt::Debug for SsoMethodItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SsoMethodItem")
            .field("name", &self.name)
            .field("display_name", &self.display_name)
            .field("login_url", &DebugUrl(&self.login_url))
            .finish()
    }
}

/// A "Check server" click waiting for `app` to fetch the server's sign-in methods.
#[derive(Clone, PartialEq, Eq)]
pub struct PendingSsoCheck {
    pub realm_url: String,
}

impl fmt::Debug for PendingSsoCheck {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingSsoCheck")
            .field("realm_url", &DebugUrl(&self.realm_url))
            .finish()
    }
}

/// A browser sign-in the user started, waiting for `app` to open `login_url`.
#[derive(Clone, PartialEq, Eq)]
pub struct PendingSsoStart {
    pub realm_url: String,
    pub method_name: String,
    pub login_url: String,
}

impl fmt::Debug for PendingSsoStart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingSsoStart")
            .field("realm_url", &DebugUrl(&self.realm_url))
            .field("method_name", &self.method_name)
            .field("login_url", &DebugUrl(&self.login_url))
            .finish()
    }
}

/// A change to the `zulip://` link handler the user asked for. Piluz never claims the scheme
/// without [`UrlSchemeAction::OptInZulipSso`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UrlSchemeAction {
    /// Make Piluz the `zulip://` handler, for browser sign-in callbacks.
    OptInZulipSso,
    /// Give `zulip://` back to the handler it had before the opt-in.
    RestoreZulipSso,
}

/// Where a message list is scrolled to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ReadingPlace {
    /// Not drawn yet.
    #[default]
    Unknown,
    /// The newest message is on screen, and the list follows new ones.
    Latest,
    /// This message is the first one in view.
    At(MessageId),
}

/// The element key of the message list.
pub const MESSAGE_LIST: &str = "messages";

/// What preparing an update is busy with.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum UpdateStep {
    #[default]
    Downloading,
    /// Unpacking and checking what was downloaded.
    Preparing,
}

/// How far [`UpdateInstall::Downloading`] has come.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UpdateProgress {
    pub step: UpdateStep,
    /// 0 to 100, or `None` while the size is unknown.
    pub percent: Option<u8>,
}

/// The last search for a new release, as Settings shows it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum UpdateCheck {
    /// None ended yet, or it found a release.
    #[default]
    Idle,
    Checking,
    UpToDate,
    Failed,
    /// This build has nowhere to look.
    Unavailable,
}

/// Who handles `zulip://` links, shared across every window. `Debug` omits the status message.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ZulipSchemeView {
    /// Piluz handles `zulip://` links because the user allowed it.
    pub opted_in: bool,
    /// Another app, such as Zulip Desktop, handles `zulip://` links now.
    pub owned_by_other: bool,
    /// The result of the last opt-in or restore, when `app` has one to show.
    pub status: Option<String>,
}

impl fmt::Debug for ZulipSchemeView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ZulipSchemeView")
            .field("opted_in", &self.opted_in)
            .field("owned_by_other", &self.owned_by_other)
            .field("has_status", &self.status.is_some())
            .finish()
    }
}

/// Result of the most recent file download attempt.
#[derive(Clone, PartialEq, Eq)]
pub enum DownloadNotice {
    Saved { file_name: String },
    Failed,
}

impl fmt::Debug for DownloadNotice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Saved { file_name } => f
                .debug_struct("Saved")
                .field("file_name_len", &file_name.len())
                .finish(),
            Self::Failed => f.write_str("Failed"),
        }
    }
}

/// Window-independent state copied from the main window to every secondary Organization window.
///
/// `Debug` omits decoded pixels and `zulip://` status text.
#[derive(Clone)]
pub struct SharedWindowState {
    pub prefs: UserPreferences,
    /// Resolved OS default download directory, shown when `prefs.download_dir` is `None`.
    pub default_download_dir: Option<String>,
    /// Whether `prefs.download_dir` is set but currently missing or not a directory.
    pub download_dir_unavailable: bool,
    /// Outcome of the most recent attachment download.
    pub download_notice: Option<DownloadNotice>,
    /// The resolved catalog locale the views draw in, `"en"` by default.
    pub locale: String,
    /// Decoded Organization logos, kept outside [`MEDIA_BYTE_CAP`] and across inactive Accounts.
    pub org_icons: BTreeMap<AccountId, Pixels>,
    /// Decoded custom window background image, shared across every window.
    pub custom_background: Option<Pixels>,
    /// Failure reason from the last custom background image attempt.
    pub background_error: Option<BackgroundError>,
    /// Accounts without a sign-in the server accepts, with their Organization's URL and reason.
    pub sign_in_required: BTreeMap<AccountId, SignInPrompt>,
    /// A newer release for the status bar and Settings to announce.
    pub available_update: Option<UpdateNotice>,
    /// The version whose [`UpdateInstall::RolledBack`] banner the user dismissed.
    pub dismissed_rollback: Option<String>,
    pub update_check: UpdateCheck,
    pub zulip_scheme: ZulipSchemeView,
    /// Currently connected `piluz --mcp` sessions.
    pub mcp_clients: Vec<McpClientStatus>,
    /// Path of the running `piluz` binary, used in copyable MCP setup commands.
    pub mcp_binary_path: String,
    /// Active visual layout variant for the MCP status bar, hover card, and click view.
    #[cfg(any(debug_assertions, test, feature = "scenes"))]
    pub mcp_variant: McpBarVariant,
}

impl Default for SharedWindowState {
    fn default() -> Self {
        Self {
            prefs: UserPreferences::default(),
            default_download_dir: None,
            download_dir_unavailable: false,
            download_notice: None,
            locale: DEFAULT_LOCALE.to_owned(),
            org_icons: BTreeMap::new(),
            custom_background: None,
            background_error: None,
            sign_in_required: BTreeMap::new(),
            available_update: None,
            dismissed_rollback: None,
            update_check: UpdateCheck::default(),
            zulip_scheme: ZulipSchemeView::default(),
            mcp_clients: Vec::new(),
            mcp_binary_path: default_mcp_binary_path(),
            #[cfg(any(debug_assertions, test, feature = "scenes"))]
            mcp_variant: McpBarVariant::default(),
        }
    }
}

impl fmt::Debug for SharedWindowState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut s = f.debug_struct("SharedWindowState");
        s.field("prefs", &self.prefs)
            .field(
                "has_default_download_dir",
                &self.default_download_dir.is_some(),
            )
            .field("download_dir_unavailable", &self.download_dir_unavailable)
            .field("download_notice", &self.download_notice)
            .field("locale", &self.locale)
            .field("org_icons", &self.org_icons.len())
            .field("has_custom_background", &self.custom_background.is_some())
            .field("has_background_error", &self.background_error.is_some())
            .field("sign_in_required", &self.sign_in_required.len())
            .field("available_update", &self.available_update)
            .field("dismissed_rollback", &self.dismissed_rollback)
            .field("update_check", &self.update_check)
            .field("zulip_scheme", &self.zulip_scheme)
            .field("mcp_clients", &self.mcp_clients.len());
        #[cfg(any(debug_assertions, test, feature = "scenes"))]
        s.field("mcp_variant", &self.mcp_variant);
        s.finish()
    }
}

/// How far installing an [`UpdateNotice`] has come.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum UpdateInstall {
    /// Piluz cannot replace this copy of itself. Clicking the notice opens the release notes, when
    /// there are any.
    #[default]
    Manual,
    /// One click downloads the release and restarts into it.
    Available,
    /// Can be cancelled.
    Downloading(UpdateProgress),
    /// Downloaded and checked. Piluz restarts by itself once nothing would be lost, such as a
    /// message being sent, or at once on a click.
    Ready,
    /// Piluz is about to quit.
    Restarting,
    /// The download failed. One click tries again.
    Failed,
    /// The release is ready, but Piluz could not restart into it. One click tries again.
    RestartFailed,
    /// The release was installed before, did not start, and was rolled back. It is not offered
    /// again.
    RolledBack,
}

/// A newer Piluz release, shown in the status bar. `Debug` prints only whether release notes
/// exist, never their URL.
#[derive(Clone, PartialEq, Eq)]
pub struct UpdateNotice {
    pub version: String,
    pub notes_url: Option<String>,
    pub install: UpdateInstall,
}

impl fmt::Debug for UpdateNotice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UpdateNotice")
            .field("version", &self.version)
            .field("has_notes_url", &self.notes_url.is_some())
            .field("install", &self.install)
            .finish()
    }
}

/// What the login form hands to `app`. `Debug` prints only the server URL's scheme and host. Dropping it clears the email and API key strings.
#[derive(Clone, PartialEq, Eq)]
pub struct LoginSubmission {
    pub realm_url: String,
    pub email: String,
    pub api_key: String,
}

impl LoginSubmission {
    /// Moves the email and API key out, leaving empty strings behind. `Drop` forbids
    /// destructuring the struct, so callers that need owned credentials use this.
    pub fn into_credentials(mut self) -> (String, String) {
        (
            std::mem::take(&mut self.email),
            std::mem::take(&mut self.api_key),
        )
    }
}

impl Drop for LoginSubmission {
    fn drop(&mut self) {
        self.email.clear();
        self.api_key.clear();
    }
}

impl fmt::Debug for LoginSubmission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoginSubmission")
            .field("realm_url", &DebugUrl(&self.realm_url))
            .field("email", &"[REDACTED]")
            .field("api_key", &"[REDACTED]")
            .finish()
    }
}

/// The add-Organization form. `Debug` omits the email and API key, prints only the server URL's
/// scheme and host, and prints only whether an error is shown.
#[derive(Clone, PartialEq)]
pub struct LoginFormState {
    pub open: bool,
    /// The form asks for a new sign-in to an Organization that is already listed, so its title does
    /// not offer to add one.
    pub reauth: bool,
    pub realm_url: TextEdit,
    pub email: TextEdit,
    /// A secure edit: masked on screen, no undo or copy, redacted by `TextEdit`'s `Debug`.
    pub api_key: TextEdit,
    pub submitting: bool,
    pub error: Option<String>,
    /// A "Check server" request is in flight.
    pub sso_checking: bool,
    /// Browser sign-in methods the server offers, from the last check.
    pub sso_methods: Vec<SsoMethodItem>,
    /// The server URL (normalized) the last "Check server" asked about, so `sso_methods` are
    /// shown and usable only while the URL field still names that server.
    pub sso_checked_url: Option<String>,
    /// The display name of the method waiting for its browser callback.
    pub sso_in_progress: Option<String>,
    pub sso_error: Option<String>,
    /// The explanation of `zulip://` links next to Step 1 is open.
    pub sso_info_open: bool,
    /// The opt-in button was pressed, so focus moves to the first method once the links are
    /// allowed. The value says whether to draw the focus ring.
    pub sso_focus_methods: Option<bool>,
}

impl Default for LoginFormState {
    fn default() -> Self {
        Self {
            open: false,
            reauth: false,
            realm_url: TextEdit::default(),
            email: TextEdit::default(),
            api_key: TextEdit::default().secure(),
            submitting: false,
            error: None,
            sso_checking: false,
            sso_methods: Vec::new(),
            sso_checked_url: None,
            sso_in_progress: None,
            sso_error: None,
            sso_info_open: false,
            sso_focus_methods: None,
        }
    }
}

impl fmt::Debug for LoginFormState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoginFormState")
            .field("open", &self.open)
            .field("reauth", &self.reauth)
            .field("realm_url", &DebugUrl(&self.realm_url.text))
            .field("email", &"[REDACTED]")
            .field("api_key", &"[REDACTED]")
            .field("submitting", &self.submitting)
            .field("has_error", &self.error.is_some())
            .field("sso_checking", &self.sso_checking)
            .field("sso_methods", &self.sso_methods)
            .field(
                "sso_checked_url",
                &self.sso_checked_url.as_deref().map(DebugUrl),
            )
            .field("sso_in_progress", &self.sso_in_progress.is_some())
            .field("has_sso_error", &self.sso_error.is_some())
            .finish()
    }
}

impl LoginFormState {
    /// Whether `sso_methods` came from a check of the server the URL field names now.
    pub fn sso_methods_current(&self) -> bool {
        let url = normalize_server_url(&self.realm_url.text);
        !url.is_empty() && self.sso_checked_url.as_deref() == Some(url.as_str())
    }

    /// The trimmed form values, or `None` when a field is blank.
    pub fn submission(&self) -> Option<LoginSubmission> {
        let realm_url = self.realm_url.text.trim();
        let email = self.email.text.trim();
        let api_key = self.api_key.text.trim();
        if realm_url.is_empty() || email.is_empty() || api_key.is_empty() {
            return None;
        }
        Some(LoginSubmission {
            realm_url: realm_url.to_owned(),
            email: email.to_owned(),
            api_key: api_key.to_owned(),
        })
    }
}

/// The inline topic filter open under one Channel in the sidebar. `Debug` omits the query text.
#[derive(Clone, PartialEq)]
pub struct ChannelTopicFilterState {
    pub channel_id: ChannelId,
    pub query: TextEdit,
}

impl fmt::Debug for ChannelTopicFilterState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChannelTopicFilterState")
            .field("channel_id", &self.channel_id)
            .field("query_len", &self.query.text.len())
            .finish()
    }
}

/// Snapshot of UI-local search, filter, and dialog fields so `zui` can emit `UserActivity` and
/// `MediaDirty` intents without `app` polling diffs across the seam.
#[derive(Clone, Default, PartialEq, Eq)]
struct UiInputSnapshot {
    show_settings: bool,
    search: String,
    dm_inbox_search: String,
    dm_inbox_unread_only: bool,
    dm_inbox_archived_only: bool,
    picker_search: Option<String>,
}

/// Everything the views draw, derived from [`AppState`], plus UI-local state that survives
/// re-projection.
///
/// `Debug` omits message bodies, decoded media, login secrets, Draft and edit text, emoji and
/// person searches, user names, local file paths, and sign-in or release-note URLs.
#[derive(Clone)]
pub struct PiluzViewState {
    pub organizations: Vec<OrgRailItem>,
    pub sidebar: SidebarView,
    pub conversation: ConversationView,
    pub status: StatusView,
    /// Decoded media pixels, byte-cap accounting, remembered image sizes, and placeholder reasons
    /// for the active Account.
    pub media: ViewMediaStore,
    /// State shared across the main window and every secondary Organization window.
    pub shared: SharedWindowState,
    /// Spoilers the user opened, by message and spoiler position in that message.
    pub open_spoilers: BTreeSet<(MessageId, usize)>,
    /// The same for rows of other Accounts in an all-Organizations search, whose message IDs can
    /// be the active Account's too.
    pub(crate) open_foreign_spoilers: BTreeSet<(AccountId, MessageId, usize)>,
    /// Channels whose Topic list is collapsed in the sidebar, by Account: two servers can give
    /// different Channels the same ID.
    pub collapsed_channels: BTreeMap<AccountId, BTreeSet<ChannelId>>,
    /// `AccountState::new_topics_opened` of each Account as of the last sync.
    pub(crate) new_topics_seen: BTreeMap<AccountId, u64>,
    pub login: LoginFormState,
    /// Ordered outbound intents raised by handlers since `app` last drained them.
    pending_intents: Vec<HostIntent>,
    /// One-shot Rune `Tx` commands drained once per poll by `main.rs`.
    pub(crate) frame_commands: FrameCommands,
    /// Last seen UI-local search/filter/picker values for emitting `UserActivity` / `MediaDirty`.
    ui_input_snapshot: UiInputSnapshot,
    /// Changes whenever the Conversation or its messages change; keys the virtual list.
    pub messages_version: u64,
    /// Changes whenever the message list shows another view or another Organization's.
    pub(crate) list_epoch: u64,
    pub composer: ComposerState,
    /// The inline edit box for the message being edited.
    pub edit_box: EditBoxState,
    pub emoji_picker: Option<EmojiPickerState>,
    /// The message whose Delete button asked for confirmation.
    pub confirm_delete: Option<MessageId>,
    /// The Organization whose Remove button asked for confirmation: always the one on screen.
    pub confirm_remove: Option<AccountId>,
    /// Mutually exclusive window-level overlay (switcher, dialog, menu, Settings, shortcuts help).
    pub overlay: Option<ActiveOverlay>,
    /// Whether the bottom MCP indicator is currently expanded via pointer hover or keyboard focus.
    pub mcp_hover_open: bool,
    /// Last Settings tab visited so reopening Settings lands on the same section.
    pub(crate) last_settings_section: SettingsSection,
    /// What the main pane shows, as the model last said.
    pub active_view: Option<ActiveView>,
    /// Unread Conversations for the Unread view, newest unread first.
    pub unread_rows: Vec<UnreadRow>,
    pub draft_rows: Vec<DraftRow>,
    /// The search field over the Inbox's Direct Message list. After changing it from code, call
    /// [`PiluzViewState::refresh_dm_inbox`].
    pub dm_inbox_search: TextEdit,
    /// The Inbox lists only Direct Messages with unread messages.
    pub dm_inbox_unread_only: bool,
    /// The Inbox lists only locally archived Direct Messages.
    pub dm_inbox_archived_only: bool,
    /// The people under the Direct Messages in the Inbox, at most [`DM_INBOX_PEOPLE_CAP`]: those
    /// the search finds, or without a search, everyone who has no recent Direct Message.
    pub dm_inbox_people: Vec<PersonRow>,
    /// The Direct Messages the Inbox lists, by index into `sidebar.direct_messages`. Found once per
    /// change of the search, so that drawing a few rows does not search all of them again.
    pub(crate) dm_inbox_matches: Vec<usize>,
    /// How many of the newest Direct Messages the Inbox lists without a search. Grows by
    /// [`DM_INBOX_PAGE`].
    pub(crate) dm_inbox_limit: usize,
    /// Whether `dm_inbox_matches` leaves out older Direct Messages.
    pub(crate) dm_inbox_has_more: bool,
    /// Channels whose sidebar row lists all its Topics instead of the newest
    /// [`SIDEBAR_TOPIC_PREVIEW`], by Account.
    pub expanded_all_topics: BTreeMap<AccountId, BTreeSet<ChannelId>>,
    /// Accounts whose muted Channels are unfolded in the sidebar. Missing means folded.
    pub muted_channels_expanded: BTreeMap<AccountId, bool>,
    /// Accounts whose sidebar lists up to [`SIDEBAR_PEOPLE_CAP`] people. Missing means the first
    /// [`SIDEBAR_PEOPLE_PREVIEW`].
    pub sidebar_people_expanded: BTreeMap<AccountId, bool>,
    /// The field over the sidebar's Channels, which filters them and their Topics.
    pub sidebar_channel_filter: TextEdit,
    /// Whether the user opened that field. It also shows while it has text.
    pub sidebar_channel_filter_open: bool,
    /// The field under one Channel that filters its Topics.
    pub channel_topic_filter: Option<ChannelTopicFilterState>,
    /// Every Channel the "Browse channels" dialog lists, by name: subscribed or not, without the
    /// archived ones.
    pub all_channels: Vec<BrowseChannelRow>,
    /// The active Account's Channels the user asked to join whose `subscription` event has not
    /// arrived. Closing the dialog does not end the wait.
    pub pending_join: BTreeSet<ChannelId>,
    /// The pane whose edge the user is dragging.
    pub(crate) pane_drag: Option<PaneDrag>,
    /// The size the user gave the Settings dialog.
    pub(crate) settings_size: DialogSize,
    /// A resize handle of the Settings dialog that is held down.
    pub(crate) settings_drag: Option<DialogDrag>,
    /// The signed-in user of the active Organization, for Settings and the sidebar's last row.
    pub profile: Option<ProfileView>,
    /// The status the user is writing for that Organization.
    pub(crate) status_editor: StatusEditor,
    /// Whether the inline character avatar picker is expanded inside the OwnStatus dialog.
    pub(crate) avatar_picker_open: bool,
    /// The file picker for a profile picture could not open.
    pub(crate) picture_picker_failed: bool,
    /// Absolute avatar URLs by the URL the server sent, for the Account in `avatar_realm`.
    /// Resolving thousands of them on every event would take milliseconds.
    pub(crate) avatar_urls: HashMap<String, Option<String>>,
    pub(crate) avatar_realm: String,
    /// The active feed view waits for its first page.
    pub feed_loading: bool,
    /// The Combined Feed waits for an older page.
    pub feed_loading_older: bool,
    /// The feed holds offline search results from the local cache.
    pub search_is_local: bool,
    /// The search on screen shows cached messages, and the cache could not apply one of its
    /// operators: `sender:` or `dm:` with an email address.
    pub search_ignored_operators: bool,
    /// The search on screen can only show cached messages, and the cache can look for nothing in
    /// its query. [`Self::search_ignored_operators`] is then set, too.
    pub search_needs_server: bool,
    /// Which results of the all-Organizations search on screen are cached messages only.
    pub all_org_cached: CachedOrgs,
    /// Organizations of which the all-Organizations search on screen could search neither the
    /// server nor the cache, as its rows would name them.
    pub all_org_skipped: Vec<String>,
    /// Mark messages read as they scroll into view.
    pub auto_mark_read: bool,
    /// The signed-in user of the active Organization, for poll votes.
    pub current_user: Option<UserId>,
    pub realm_url: String,
    pub reminders_supported: bool,
    pub followed_topics: Vec<(ChannelId, String)>,
    /// The search field in the Conversation pane header.
    pub search: TextEdit,
    /// The query of the last search copied into `search`.
    search_synced: Option<String>,
    /// The message `j`, `k`, and the arrow keys moved to, by index into
    /// `conversation.messages`.
    pub selected_message_index: Option<usize>,
    pub(crate) new_messages_start: Option<MessageId>,
    /// Whether the user opened or closed the sidebar. `None` shows it when the window is wide
    /// enough.
    pub sidebar_open: Option<bool>,
    /// `sidebar_open` from before the switcher showed the sidebar for its remove question.
    pub(crate) sidebar_before_remove: Option<Option<bool>>,
    /// The window was narrow at its last layout. Handlers read this; views read the width itself.
    pub(crate) narrow_window: bool,
    /// The window's width at its last layout, for handlers.
    pub(crate) window_width: f32,
    /// Unread messages that were on screen while auto-mark-read was on, waiting for `app` to
    /// drain them with [`PiluzViewState::drain_seen_messages`].
    pub pending_seen_messages: Vec<MessageId>,
    /// The "Add option" and "Add task" fields of poll and todo cards, by message.
    pub widget_drafts: BTreeMap<MessageId, TextEdit>,
    /// The message list's last visible rows and the `messages_version` they were measured at,
    /// replayed when auto-mark-read turns on without a scroll.
    last_visible_rows: Option<(u64, VisibleRows)>,
    /// The rows of `conversation.topics` on screen in the view of a Channel.
    pub(crate) visible_topics: Option<VisibleRows>,
    /// The messages in `last_visible_rows` are in other rows since the last sync, and the list has
    /// not been drawn with them yet.
    visible_rows_moved: bool,
    reading_place: ReadingPlace,
    tr_cached: Tr,
    /// The people the Direct Message picker lists, by name: active users and the current user.
    pub active_users: Vec<DmPickerUser>,
    /// The time zone message times are shown in.
    pub timestamp_tz: TimeZone,
    /// What message times take as the current time, in Unix seconds. `None` reads the clock.
    pub timestamp_now_secs: Option<i64>,
}

impl Default for PiluzViewState {
    fn default() -> Self {
        Self {
            organizations: Vec::new(),
            sidebar: SidebarView::default(),
            conversation: ConversationView::default(),
            status: StatusView::default(),
            media: ViewMediaStore::default(),
            shared: SharedWindowState::default(),
            open_spoilers: BTreeSet::new(),
            open_foreign_spoilers: BTreeSet::new(),
            collapsed_channels: BTreeMap::new(),
            new_topics_seen: BTreeMap::new(),
            login: LoginFormState::default(),
            pending_intents: Vec::new(),
            frame_commands: FrameCommands::default(),
            ui_input_snapshot: UiInputSnapshot::default(),
            messages_version: 0,
            list_epoch: 0,
            composer: ComposerState::default(),
            edit_box: EditBoxState::default(),
            emoji_picker: None,
            confirm_delete: None,
            confirm_remove: None,
            overlay: None,
            mcp_hover_open: false,
            last_settings_section: SettingsSection::default(),
            active_view: None,
            unread_rows: Vec::new(),
            draft_rows: Vec::new(),
            dm_inbox_search: TextEdit::default(),
            dm_inbox_unread_only: false,
            dm_inbox_archived_only: false,
            dm_inbox_people: Vec::new(),
            dm_inbox_matches: Vec::new(),
            dm_inbox_limit: DM_INBOX_PREVIEW,
            dm_inbox_has_more: false,
            expanded_all_topics: BTreeMap::new(),
            muted_channels_expanded: BTreeMap::new(),
            sidebar_people_expanded: BTreeMap::new(),
            sidebar_channel_filter: TextEdit::default(),
            sidebar_channel_filter_open: false,
            channel_topic_filter: None,
            all_channels: Vec::new(),
            pending_join: BTreeSet::new(),
            pane_drag: None,
            settings_size: DialogSize::default(),
            settings_drag: None,
            profile: None,
            status_editor: StatusEditor::default(),
            avatar_picker_open: false,
            picture_picker_failed: false,
            avatar_urls: HashMap::new(),
            avatar_realm: String::new(),
            feed_loading: false,
            feed_loading_older: false,
            search_is_local: false,
            search_ignored_operators: false,
            search_needs_server: false,
            all_org_cached: CachedOrgs::None,
            all_org_skipped: Vec::new(),
            auto_mark_read: false,
            current_user: None,
            realm_url: String::new(),
            reminders_supported: false,
            followed_topics: Vec::new(),
            search: TextEdit::default(),
            search_synced: None,
            selected_message_index: None,
            new_messages_start: None,
            sidebar_open: None,
            sidebar_before_remove: None,
            narrow_window: false,
            window_width: 0.0,
            pending_seen_messages: Vec::new(),
            widget_drafts: BTreeMap::new(),
            last_visible_rows: None,
            visible_topics: None,
            visible_rows_moved: false,
            reading_place: ReadingPlace::Unknown,
            tr_cached: Tr::new(DEFAULT_LOCALE),
            active_users: Vec::new(),
            timestamp_tz: TimeZone::Local,
            timestamp_now_secs: None,
        }
    }
}

/// An [`ActiveView`] as `Debug` may print it: Topic names, Direct Message participants, and
/// search queries stay out.
struct DebugActiveView<'a>(&'a ActiveView);

impl fmt::Debug for DebugActiveView<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            ActiveView::Conversation(ConversationKey::ChannelTopic { channel_id, topic }) => f
                .debug_struct("ChannelTopic")
                .field("channel_id", channel_id)
                .field("topic_len", &topic.len())
                .finish(),
            ActiveView::Conversation(ConversationKey::DirectMessage(users)) => f
                .debug_struct("DirectMessage")
                .field("users", &users.len())
                .finish(),
            ActiveView::Inbox { selected } => f
                .debug_struct("Inbox")
                .field("selected", &selected.is_some())
                .finish(),
            ActiveView::Search { query } => f
                .debug_struct("Search")
                .field("query_len", &query.len())
                .finish(),
            ActiveView::AllOrganizationsSearch { query } => f
                .debug_struct("AllOrganizationsSearch")
                .field("query_len", &query.len())
                .finish(),
            ActiveView::CombinedFeed => f.write_str("CombinedFeed"),
            ActiveView::Channel(id) => f.debug_tuple("Channel").field(id).finish(),
            ActiveView::Unread => f.write_str("Unread"),
            ActiveView::Drafts => f.write_str("Drafts"),
            ActiveView::Starred => f.write_str("Starred"),
            ActiveView::Mentions => f.write_str("Mentions"),
        }
    }
}

impl fmt::Debug for PiluzViewState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PiluzViewState")
            .field("organizations", &self.organizations.len())
            .field("channels", &self.sidebar.channels.len())
            .field("direct_messages", &self.sidebar.direct_messages.len())
            .field("conversation_key", &self.conversation.key.is_some())
            .field("messages", &self.conversation.messages)
            .field("status", &self.status)
            .field("media", &self.media)
            .field("shared", &self.shared)
            .field("open_spoilers", &self.open_spoilers.len())
            .field("open_foreign_spoilers", &self.open_foreign_spoilers.len())
            .field("collapsed_channels", &self.collapsed_channels)
            .field("new_topics_seen", &self.new_topics_seen)
            .field("login", &self.login)
            .field("pending_intents", &self.pending_intents)
            .field("messages_version", &self.messages_version)
            .field("composer", &self.composer)
            .field("edit_box", &self.edit_box)
            .field("emoji_picker", &self.emoji_picker)
            .field("confirm_delete", &self.confirm_delete)
            .field("confirm_remove", &self.confirm_remove)
            .field("overlay", &self.overlay)
            .field(
                "active_view",
                &self.active_view.as_ref().map(DebugActiveView),
            )
            .field("unread_rows", &self.unread_rows)
            .field("draft_rows", &self.draft_rows)
            .field("people", &self.sidebar.people.len())
            .field("dm_inbox_search_len", &self.dm_inbox_search.text.len())
            .field("dm_inbox_unread_only", &self.dm_inbox_unread_only)
            .field("dm_inbox_archived_only", &self.dm_inbox_archived_only)
            .field("dm_inbox_people", &self.dm_inbox_people.len())
            .field("dm_inbox_matches", &self.dm_inbox_matches.len())
            .field("dm_inbox_limit", &self.dm_inbox_limit)
            .field("dm_inbox_has_more", &self.dm_inbox_has_more)
            .field("expanded_all_topics", &self.expanded_all_topics)
            .field("muted_channels_expanded", &self.muted_channels_expanded)
            .field("sidebar_people_expanded", &self.sidebar_people_expanded)
            .field(
                "sidebar_channel_filter_len",
                &self.sidebar_channel_filter.text.len(),
            )
            .field(
                "sidebar_channel_filter_open",
                &self.sidebar_channel_filter_open,
            )
            .field("channel_topic_filter", &self.channel_topic_filter)
            .field("all_channels", &self.all_channels.len())
            .field("pending_join", &self.pending_join)
            .field("pane_drag", &self.pane_drag)
            .field("settings_size", &self.settings_size)
            .field("settings_drag", &self.settings_drag)
            .field("profile", &self.profile)
            .field("status_editor", &self.status_editor)
            .field("picture_picker_failed", &self.picture_picker_failed)
            .field("feed_loading", &self.feed_loading)
            .field("feed_loading_older", &self.feed_loading_older)
            .field("search_is_local", &self.search_is_local)
            .field("search_ignored_operators", &self.search_ignored_operators)
            .field("search_needs_server", &self.search_needs_server)
            .field("all_org_cached", &self.all_org_cached)
            .field("all_org_skipped", &self.all_org_skipped.len())
            .field("auto_mark_read", &self.auto_mark_read)
            .field("search_len", &self.search.text.len())
            .field("selected_message_index", &self.selected_message_index)
            .field("new_messages_start", &self.new_messages_start)
            .field("sidebar_open", &self.sidebar_open)
            .field("sidebar_before_remove", &self.sidebar_before_remove)
            .field("narrow_window", &self.narrow_window)
            .field("pending_seen_messages", &self.pending_seen_messages.len())
            .field("widget_drafts", &self.widget_drafts.len())
            .field("active_users", &self.active_users.len())
            .field("timestamp_tz", &self.timestamp_tz)
            .field("timestamp_now_secs", &self.timestamp_now_secs)
            .finish()
    }
}

pub(crate) fn initials(name: &str) -> String {
    let letters: String = name
        .split_whitespace()
        .filter_map(|w| w.chars().next())
        .take(2)
        .flat_map(char::to_uppercase)
        .collect();
    if letters.is_empty() {
        "?".to_owned()
    } else {
        letters
    }
}

/// The first letters of the first two names in the label of a group.
pub(crate) fn group_initials(label: &str) -> String {
    let first = |name: &str| name.trim_start().chars().next();
    initials(
        &label
            .split(',')
            .filter_map(first)
            .take(2)
            .map(|c| format!("{c} "))
            .collect::<String>(),
    )
}

/// What [`PiluzViewState::record_visible_rows`] found for the host.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct RowsNoted {
    /// Unread messages were queued to be marked read.
    pub seen_queued: bool,
    /// An image dropped for the cap is wanted again.
    pub media_needed: bool,
}

pub(crate) fn user_name(acct: &AccountState, tr: Tr, id: UserId) -> &str {
    acct.users
        .get(&id)
        .map_or(t!(tr, "people.unknown_user"), |u| u.full_name.as_str())
}

/// The sidebar and title label of a Direct Message: the other participants, or the current
/// user marked "(you)" for a self-DM.
fn dm_label(acct: &AccountState, tr: Tr, users: &[UserId]) -> String {
    let others: Vec<&str> = users
        .iter()
        .filter(|u| Some(**u) != acct.user_id)
        .map(|u| user_name(acct, tr, *u))
        .collect();
    if !others.is_empty() {
        return others.join(", ");
    }
    match acct.user_id.and_then(|me| acct.users.get(&me)) {
        Some(me) => t!(tr, "people.you_suffix", name = me.full_name),
        None => t!(tr, "people.you").to_owned(),
    }
}

/// The newest message of a Direct Message as its list row shows it.
fn preview_line(acct: &AccountState, tr: Tr, is_group: bool, p: &DmPreview) -> Option<String> {
    if p.preview_text.is_empty() {
        return None;
    }
    let sender = if acct.user_id == Some(p.sender_id) {
        t!(tr, "people.you")
    } else if is_group {
        // The name in the message is the one its sender had then.
        acct.users
            .get(&p.sender_id)
            .map_or(p.sender_name.as_str(), |u| u.full_name.as_str())
    } else {
        return Some(p.preview_text.clone());
    };
    Some(format!("{sender}: {}", p.preview_text))
}

impl PiluzViewState {
    /// A fresh projection with the login form closed.
    pub fn from_app_state(app: &AppState) -> Self {
        let mut view = Self::default();
        view.sync_from_app_state(app);
        view
    }

    /// Queues an outbound intent for `AppHost`.
    pub fn push_intent(&mut self, intent: HostIntent) {
        self.pending_intents.push(intent);
    }

    /// Queues a domain [`UiAction`] intent for `AppHost`.
    pub fn push_action(&mut self, action: UiAction) {
        self.pending_intents.push(HostIntent::Ui(action));
    }

    /// Inspects queued outbound intents without draining them.
    pub fn pending_intents(&self) -> &[HostIntent] {
        &self.pending_intents
    }

    /// Drains all queued outbound intents in the exact order they were raised.
    pub fn drain_intents(&mut self) -> Vec<HostIntent> {
        std::mem::take(&mut self.pending_intents)
    }

    /// Extracts every queued intent matching `pred`, preserving order among both extracted and
    /// remaining intents.
    pub fn take_intents_matching(&mut self, pred: impl Fn(&HostIntent) -> bool) -> Vec<HostIntent> {
        let mut taken = Vec::new();
        let mut kept = Vec::new();
        for intent in self.pending_intents.drain(..) {
            if pred(&intent) {
                taken.push(intent);
            } else {
                kept.push(intent);
            }
        }
        self.pending_intents = kept;
        taken
    }

    /// Whether any file attachment upload is queued in this window.
    pub fn has_pending_uploads(&self) -> bool {
        self.pending_intents
            .iter()
            .any(|i| matches!(i, HostIntent::Upload(_)))
    }

    /// Collects composer edits and UI-local filter/dialog changes into `pending_intents`.
    pub fn collect_pending_ui_intents(&mut self) {
        self.collect_composer_edits();
        let settings_open = self.is_settings_open();
        let typed_changed = self.ui_input_snapshot.show_settings != settings_open
            || self.ui_input_snapshot.search != self.search.text
            || self.ui_input_snapshot.dm_inbox_search != self.dm_inbox_search.text
            || self.ui_input_snapshot.dm_inbox_unread_only != self.dm_inbox_unread_only
            || self.ui_input_snapshot.dm_inbox_archived_only != self.dm_inbox_archived_only;
        let picker_text = self.emoji_picker.as_ref().map(|p| p.search.text.as_str());
        let picker_changed = picker_text != self.ui_input_snapshot.picker_search.as_deref();
        if typed_changed {
            self.ui_input_snapshot.show_settings = settings_open;
            self.ui_input_snapshot.search.clone_from(&self.search.text);
            self.ui_input_snapshot
                .dm_inbox_search
                .clone_from(&self.dm_inbox_search.text);
            self.ui_input_snapshot.dm_inbox_unread_only = self.dm_inbox_unread_only;
            self.ui_input_snapshot.dm_inbox_archived_only = self.dm_inbox_archived_only;
            self.pending_intents.push(HostIntent::UserActivity);
            self.pending_intents.push(HostIntent::MediaDirty);
        }
        if picker_changed {
            self.ui_input_snapshot.picker_search = picker_text.map(str::to_owned);
            self.pending_intents.push(HostIntent::MediaDirty);
        }
    }

    /// Closes the login form. A browser sign-in still waiting for its callback is cancelled,
    /// and the form's error messages are cleared.
    pub fn close_login(&mut self) {
        let login = &mut self.login;
        login.open = false;
        login.reauth = false;
        login.error = None;
        login.sso_error = None;
        login.sso_info_open = false;
        login.sso_focus_methods = None;
        if login.sso_in_progress.take().is_some() {
            self.pending_intents
                .push(HostIntent::Sso(SsoIntent::Cancel));
        }
    }

    /// Opens the login form to add an Organization, closing the dialogs over the window and a
    /// question about removing an Organization.
    pub fn open_login(&mut self) {
        self.login.open = true;
        self.login.reauth = false;
        self.close_dialogs();
        self.close_remove_question();
    }

    /// Opens the login form to sign in again to the Organization at `realm_url`. What the form
    /// held about another server goes: the email and API key typed for it, its sign-in methods,
    /// its error messages, and a browser sign-in waiting for its callback.
    pub(crate) fn open_login_for(&mut self, realm_url: &str) {
        let login = &mut self.login;
        login.error = None;
        login.sso_error = None;
        login.sso_info_open = false;
        login.sso_focus_methods = None;
        if normalize_server_url(&login.realm_url.text) != normalize_server_url(realm_url) {
            login.email = TextEdit::default();
            login.api_key = TextEdit::default().secure();
            login.sso_methods.clear();
            login.sso_checked_url = None;
            if login.sso_in_progress.take().is_some() {
                self.pending_intents
                    .push(HostIntent::Sso(SsoIntent::Cancel));
            }
        }
        self.login
            .realm_url
            .replace_text(display_realm_for_input(realm_url));
        self.open_login();
        self.login.reauth = true;
    }

    /// Whether the sidebar lists up to [`SIDEBAR_PEOPLE_CAP`] people of the active Account.
    pub(crate) fn lists_all_people(&self) -> bool {
        self.active_account()
            .and_then(|account| self.sidebar_people_expanded.get(account))
            .is_some_and(|expanded| *expanded)
    }

    /// Lists up to [`SIDEBAR_PEOPLE_CAP`] people of the active Account in the sidebar, or the first
    /// [`SIDEBAR_PEOPLE_PREVIEW`].
    pub(crate) fn list_all_people(&mut self, all: bool) {
        if let Some(account) = self.active_account().cloned() {
            self.sidebar_people_expanded.insert(account, all);
        }
    }

    /// Closes whichever window-level dialog, menu, or overlay is open.
    pub fn close_dialogs(&mut self) {
        self.close_overlay();
    }

    /// The zoom factor applied to the root view for the configured font size percentage.
    pub(crate) fn zoom_factor(&self) -> f32 {
        self.shared.prefs.font_size_percent.map_or(1.0, |pct| {
            let clamped = UserPreferences::clamp_font_size(pct);
            f32::from(clamped) / 100.0
        })
    }

    /// The sidebar section heading font size in points.
    pub(crate) fn sidebar_section_font_size(&self) -> u16 {
        self.shared.prefs.sidebar_section_font_size.map_or(
            SIDEBAR_SECTION_FONT_SIZE_DEFAULT,
            UserPreferences::clamp_sidebar_section_font_size,
        )
    }

    /// The `(sans, mono)` CSS family lists for `font_family`.
    pub(crate) fn font_family_css(&self) -> (String, String) {
        let sans = match self
            .shared
            .prefs
            .font_family
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(name) => {
                let escaped = name.replace('\\', "\\\\").replace('"', "\\\"");
                format!("\"{escaped}\", Inter")
            }
            None => "Inter".to_owned(),
        };
        (sans, "ui-monospace".to_owned())
    }

    /// Sets the configured font family and queues a font family update for `app` when it changes.
    pub fn set_font_family(&mut self, family: Option<String>) {
        if self.shared.prefs.font_family != family {
            self.shared.prefs.font_family = family;
            self.frame_commands.font_families = Some(self.font_family_css());
        }
    }

    /// Returns the Rune [`ColorScheme`] matching the current theme mode preference.
    pub fn color_scheme(&self) -> ColorScheme {
        match self.shared.prefs.theme_mode {
            ThemeMode::Dark => ColorScheme::Dark,
            ThemeMode::Light => ColorScheme::Light,
            ThemeMode::System => ColorScheme::System,
        }
    }

    /// Sets the decoded custom window background image (or clears it with `None`).
    pub fn set_custom_background(&mut self, pixels: Option<Pixels>) {
        self.shared.custom_background = pixels;
        if self.shared.custom_background.is_some() {
            self.shared.background_error = None;
        }
    }

    /// Sets or clears the error from the last custom background image attempt.
    pub fn set_background_error(&mut self, error: Option<BackgroundError>) {
        self.shared.background_error = error;
    }

    /// Stable version tag for virtual lists that changes whenever the resolved theme or
    /// background changes, ensuring cached rows repaint with the new palette.
    pub(crate) fn theme_version(&self, dark_mode: bool) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        dark_mode.hash(&mut h);
        self.shared.prefs.theme_preset.hash(&mut h);
        self.shared.prefs.background.hash(&mut h);
        self.shared.prefs.background_strength.hash(&mut h);
        self.shared.custom_background.is_some().hash(&mut h);
        h.finish()
    }

    /// Copies user preferences into the view, updating the resolved locale and queueing font
    /// family and color scheme updates when changed.
    pub fn apply_preferences(&mut self, prefs: &UserPreferences, system_languages: &[String]) {
        let font_changed = self.shared.prefs.font_family != prefs.font_family;
        let mode_changed = self.shared.prefs.theme_mode != prefs.theme_mode;
        self.shared.prefs.clone_from(prefs);
        if font_changed {
            self.frame_commands.font_families = Some(self.font_family_css());
        }
        if mode_changed {
            self.frame_commands.color_scheme = Some(self.color_scheme());
        }
        match &self.shared.prefs.locale {
            Some(locale) => {
                let locale = locale.clone();
                self.set_locale(&locale);
            }
            None => self.set_locale_from_languages(system_languages),
        }
        self.close_what_asks_about_a_hidden_message();
    }

    /// Drains all one-shot Rune `Tx` commands produced since the last frame.
    pub fn take_frame_commands(&mut self) -> FrameCommands {
        self.visible_rows_moved = false;
        std::mem::take(&mut self.frame_commands)
    }

    /// Opens the login form when no Organization exists, for first start.
    pub fn open_login_if_empty(&mut self) {
        if self.organizations.is_empty() {
            self.open_login();
        }
    }

    /// The catalog locale the views draw in: [`SharedWindowState::locale`] resolved against the
    /// catalog, `"en"` when it is empty or unknown.
    pub fn effective_locale(&self) -> &'static str {
        i18n::resolve_locale(&self.shared.locale)
    }

    /// Switches the views to `locale`, matched against the catalog (`pt-BR` draws in `pt`,
    /// an unknown tag in English). Message rows redraw at once. Labels the projection builds,
    /// such as Direct Message names and the typing line, follow on the next
    /// [`PiluzViewState::sync_from_app_state`].
    pub fn set_locale(&mut self, locale: &str) {
        let id = i18n::resolve_locale(locale);
        if self.shared.locale != id {
            self.shared.locale = id.to_owned();
            self.tr_cached = Tr::new(id);
            self.messages_version = self.messages_version.wrapping_add(1);
        }
    }

    /// Picks the catalog locale that best matches the user's languages, most preferred first,
    /// as the OS lists them.
    pub fn set_locale_from_languages(&mut self, langs: &[String]) {
        self.set_locale(i18n::negotiate_locale(langs));
    }

    /// Labels the reply box of a notification.
    pub fn notification_reply_label(&self) -> &'static str {
        t!(self.tr(), "notification.reply")
    }

    /// The text of the notification about a reply that could not be sent.
    pub fn notification_reply_failed(&self) -> &'static str {
        t!(self.tr(), "notification.reply_failed")
    }

    pub fn notification_draft_received(&self) -> &'static str {
        t!(self.tr(), "notification.draft_received")
    }

    pub(crate) fn tr(&self) -> Tr {
        if self.tr_cached.matches(&self.shared.locale) {
            self.tr_cached
        } else {
            Tr::new(&self.shared.locale)
        }
    }

    /// Re-projects `app` into the model-derived fields. UI-local state (spoilers, collapsed
    /// Channels, the login form, and pending intents) is kept, and so are the decoded images
    /// that [`PiluzViewState::referenced_media_urls`] still lists. `messages_version`
    /// changes only when the view, the Conversation, its messages, or whether it has older ones
    /// do, or the edit box, a Delete confirmation, or the selected message changes how a row
    /// draws. Composer text follows the rules of [`PiluzViewState::sync_composer_from_app_state`]. The search field
    /// takes the model's query only when that query changes, and empties when the user leaves
    /// the search results.
    pub fn sync_from_app_state(&mut self, app: &AppState) {
        let was_connected = self.status.connection == ConnectionState::Connected;
        self.organizations = app
            .accounts
            .iter()
            .map(|a| {
                let name = if a.realm_name.is_empty() {
                    a.realm_url.clone()
                } else {
                    a.realm_name.clone()
                };
                OrgRailItem {
                    account_id: a.id.clone(),
                    initials: initials(&name),
                    name,
                    active: app.active_account.as_ref() == Some(&a.id),
                    unread: a.unread.total_unread_count(),
                }
            })
            .collect();
        self.all_channels = app.active().map(project_channels).unwrap_or_default();
        self.status = StatusView {
            connection: app.active().map(|a| a.connection).unwrap_or_default(),
            has_accounts: !app.accounts.is_empty(),
            total_unread: app.total_unread(),
        };
        self.sync_channel_browser();
        if self.confirm_remove.is_some() && self.confirm_remove != app.active_account {
            self.close_remove_question();
        }
        self.drop_hidden_channel_menu();
        // Before the sidebar, whose rows say which Channels are expanded.
        self.follow_new_topics(app);

        let acct = app.active();
        self.active_users = acct
            .map(|a| self.project_active_users(a, app.now_ms))
            .unwrap_or_default();
        let (sidebar, conversation) = match acct {
            Some(acct) => (
                self.project_sidebar(acct, app.now_ms),
                project_conversation(app, acct, self.tr()),
            ),
            None => (SidebarView::default(), ConversationView::default()),
        };
        let active_view = acct.and_then(|a| a.active_view.clone());
        self.sidebar = sidebar;
        let channels = &self.sidebar.channels;
        self.channel_topic_filter
            .take_if(|f| !channels.iter().any(|c| c.id == f.channel_id));
        self.unread_rows = acct
            .map(|a| project_unread(a, self.tr()))
            .unwrap_or_default();
        self.feed_loading = acct.is_some_and(|a| a.feed_loading);
        let feed_loading_older = acct.is_some_and(|a| a.feed_loading_older);
        let feed_loading_older_changed = self.feed_loading_older != feed_loading_older;
        self.feed_loading_older = feed_loading_older;
        self.search_is_local = acct.is_some_and(|a| a.search_is_local);
        let sources = acct.map(|a| SearchSources::of(app, a)).unwrap_or_default();
        self.search_ignored_operators = sources.ignored_operators;
        self.search_needs_server = sources.needs_server;
        self.all_org_cached = sources.cached;
        self.all_org_skipped = sources.skipped;
        let auto_mark_was_on = self.auto_mark_read;
        self.auto_mark_read = acct.is_some_and(|a| a.auto_mark_read);
        self.current_user = acct.and_then(|a| a.user_id);
        self.realm_url = acct.map(|a| a.realm_url.clone()).unwrap_or_default();
        self.reminders_supported = acct.is_some_and(AccountState::supports_reminders);
        self.followed_topics = acct
            .map(|a| a.unread.topic_policies())
            .unwrap_or_default()
            .into_iter()
            .filter(|(_, _, policy)| *policy == VisibilityPolicy::Followed)
            .map(|(channel, topic, _)| (channel, topic))
            .collect();
        let profile = acct.map(|a| self.project_profile(a));
        self.sync_status_editor(profile.as_ref());
        self.profile = profile;
        if let Some(ActiveOverlay::DmPicker(picker)) = &mut self.overlay {
            // Someone deactivated while selected can no longer be messaged.
            let users = &self.active_users;
            picker
                .selected
                .retain(|id| users.iter().any(|u| u.id == *id));
        }
        let view_changed =
            conversation.key != self.conversation.key || active_view != self.active_view;
        if view_changed
            || feed_loading_older_changed
            || conversation.has_older != self.conversation.has_older
            || conversation.messages != self.conversation.messages
            || conversation.topics != self.conversation.topics
            || conversation.outbox != self.conversation.outbox
        {
            self.messages_version = self.messages_version.wrapping_add(1);
        }
        if !view_changed && self.submits_below_the_view(&conversation) {
            // The list starts over at its end.
            self.list_epoch = self.list_epoch.wrapping_add(1);
            self.forget_visible_rows();
        }
        if view_changed {
            self.list_epoch = self.list_epoch.wrapping_add(1);
            self.emoji_picker = None;
            self.confirm_delete = None;
            self.selected_message_index = None;
            self.forget_visible_rows();
            // Going back from a Topic to its Channel ends up at that Topic and selects its
            // first message when loaded so `l`/`Right`/`Enter` re-opens it.
            if let (
                Some(ActiveView::Channel(channel)),
                Some(ConversationKey::ChannelTopic { channel_id, topic }),
            ) = (&active_view, &self.conversation.key)
                && channel == channel_id
                && let Some(row) = conversation
                    .topics
                    .iter()
                    .find(|t| topic_key(&t.topic) == topic_key(topic))
            {
                self.frame_commands.reveal_row = Some(topic_key(topic));
                if let RowStart::Message(at) = row.start {
                    self.selected_message_index = Some(at);
                }
            }
        } else if let Some(i) = self.selected_message_index {
            // The selection follows its message, or in the Combined Feed the newer post that
            // replaced it in the same Conversation.
            let old = self.conversation.messages.get(i);
            let selected = old.map(MessageRow::identity);
            let moved_to = conversation
                .messages
                .iter()
                .position(|m| Some(m.identity()) == selected)
                .or_else(|| {
                    (active_view == Some(ActiveView::CombinedFeed))
                        .then_some(old)
                        .flatten()
                        .and_then(|old| {
                            let key = feed_conversation_key(&old.conversation);
                            conversation
                                .messages
                                .iter()
                                .rposition(|m| feed_conversation_key(&m.conversation) == key)
                        })
                });
            let last = conversation.messages.len().checked_sub(1);
            self.selected_message_index = match moved_to {
                Some(at) => Some(at),
                // The row now in its place can be another Organization's, and `r` would go there.
                None if matches!(active_view, Some(ActiveView::AllOrganizationsSearch { .. })) => {
                    None
                }
                None => last.map(|last| i.min(last)),
            };
        }
        if let Some((_, rows)) = &self.last_visible_rows {
            let first = rows.overlapping.start.saturating_sub(1);
            let shown = |c: &ConversationView| {
                let row = c.messages.get(first).map(MessageRow::identity);
                row.map(|(id, account)| (id, account.cloned()))
            };
            self.visible_rows_moved |= shown(&self.conversation) != shown(&conversation);
        }
        self.active_view = active_view;
        self.conversation = conversation;
        let unread_list_was_stale = !was_connected && self.new_messages_start.is_none();
        if view_changed || unread_list_was_stale {
            let first_unread = acct
                .zip(self.conversation.key.as_ref())
                .and_then(|(a, key)| a.unread.unread_ids(key).first().copied());
            if view_changed {
                self.new_messages_start = first_unread;
            } else {
                self.start_new_messages_at(first_unread);
            }
        }
        let menu_message = self.message_menu().map(|menu| menu.message);
        if view_changed || menu_message.is_some_and(|id| self.own_message(id).is_none()) {
            self.drop_message_menu();
        }
        // Deleted elsewhere, a message takes its Delete question along. Left set, the question
        // would swallow the next Escape.
        if let Some(id) = self.confirm_delete
            && !self.conversation.messages.iter().any(|m| m.is_own(id))
        {
            self.confirm_delete = None;
        }
        self.sync_composer_inner(app, false);
        // After the composer, which clears the search when the Organization changed.
        self.refresh_dm_inbox();
        self.prune_media();
        self.sync_search_from_view();
        if self.auto_mark_read && !auto_mark_was_on {
            self.recheck_visible_rows();
        }
    }

    /// Copies the model's search query into the search field when it differs from the query
    /// copied last time, so typing in the field is never overwritten by the same query. Leaving
    /// the search results empties the field; text typed but never searched for stays.
    fn sync_search_from_view(&mut self) {
        let query = self.active_view.as_ref().and_then(ActiveView::search_query);
        if query == self.search_synced.as_deref() {
            return;
        }
        // `None` here means the view was a search at the last sync and is not any more.
        let text = query.unwrap_or_default().to_owned();
        self.search_synced = query.map(str::to_owned);
        if self.search.text != text {
            let end = text.len();
            self.search.replace_text(text);
            self.search.set_caret(end);
        }
    }

    /// Whether the search on screen covers all Organizations.
    pub(crate) fn shows_all_orgs_search(&self) -> bool {
        matches!(
            self.active_view,
            Some(ActiveView::AllOrganizationsSearch { .. })
        )
    }

    /// Whether the scope of the search on screen can be changed: there is more than one
    /// Organization to search.
    pub(crate) fn offers_search_scope(&self) -> bool {
        self.organizations.len() > 1
            && self
                .active_view
                .as_ref()
                .is_some_and(|v| v.search_query().is_some())
    }

    /// The action that searches for `query`: in all Organizations while the search on screen covers
    /// them, else in the active one.
    pub(crate) fn search_action(&self, query: String) -> UiAction {
        if self.shows_all_orgs_search() {
            UiAction::SearchAllOrganizations(query)
        } else {
            UiAction::Search(query)
        }
    }

    /// Runs the search on screen again in the other scope, with the text in the search field if
    /// there is any.
    pub(crate) fn toggle_search_scope(&mut self) {
        let Some(shown) = self.active_view.as_ref().and_then(ActiveView::search_query) else {
            return;
        };
        let typed = self.search.text.trim();
        let query = if typed.is_empty() { shown } else { typed }.to_owned();
        self.push_action(if self.shows_all_orgs_search() {
            UiAction::Search(query)
        } else {
            UiAction::SearchAllOrganizations(query)
        });
    }

    /// Drops UI state tied to the Organization being left: the Direct Message picker, the "Browse
    /// channels" dialog, the Channels being joined, search text, the Inbox's search, filter, and
    /// pages, the Channel and Topic filters, widget drafts, the selected message, and messages seen
    /// but not yet drained.
    pub(crate) fn clear_virtual_view_ui(&mut self) {
        self.clear_account_overlays();
        self.pending_join.clear();
        self.sidebar_channel_filter.replace_text(String::new());
        self.sidebar_channel_filter_open = false;
        self.channel_topic_filter = None;
        self.dm_inbox_search.replace_text(String::new());
        self.dm_inbox_unread_only = false;
        self.dm_inbox_archived_only = false;
        self.dm_inbox_limit = DM_INBOX_PREVIEW;
        if !self.search.text.is_empty() {
            self.search.replace_text(String::new());
        }
        self.search_synced = None;
        self.widget_drafts.clear();
        self.pending_seen_messages.clear();
        self.selected_message_index = None;
        self.forget_visible_rows();
    }

    /// Whether the user has just submitted a message while the end of the list was out of view.
    fn submits_below_the_view(&self, new: &ConversationView) -> bool {
        let old = &self.conversation;
        let known = |row: &OutboxRow| old.outbox.iter().any(|r| r.local_id == row.local_id);
        new.outbox.iter().any(|row| !known(row))
            && self.last_visible_rows.as_ref().is_some_and(|(_, rows)| {
                rows.overlapping.end < 1 + old.messages.len() + old.outbox.len()
            })
    }

    /// Forgets where the message list was scrolled to, for a list that shows something else.
    fn forget_visible_rows(&mut self) {
        self.last_visible_rows = None;
        self.visible_topics = None;
        self.visible_rows_moved = false;
        self.frame_commands.scroll_anchor = None;
        self.frame_commands.reveal_row = None;
        self.reading_place = ReadingPlace::Unknown;
    }

    /// The message `j` and `k` moved to.
    pub fn selected_message(&self) -> Option<MessageId> {
        let messages = &self.conversation.messages;
        messages.get(self.selected_message_index?).map(|m| m.id)
    }

    /// Selects the message `id` if the list has it.
    pub fn select_message(&mut self, id: MessageId) {
        let at = self.conversation.messages.iter().position(|m| m.id == id);
        if at.is_some() && self.selected_message_index != at {
            self.selected_message_index = at;
            self.messages_version = self.messages_version.wrapping_add(1);
        }
    }

    /// Scrolls the list to the message `id` before the next frame, or to the one after it when it
    /// is gone. Returns the message it scrolls to: `None` when the list starts later than `id`, or
    /// is empty.
    pub fn reveal_message(&mut self, id: MessageId) -> Option<MessageId> {
        let messages = &self.conversation.messages;
        messages.first().filter(|m| m.id <= id)?;
        let row = messages.iter().find(|m| m.id >= id).or(messages.last())?;
        let revealed = row.id;
        self.frame_commands.reveal_row = Some(row.list_key());
        self.reading_place = ReadingPlace::Unknown;
        Some(revealed)
    }

    /// Where the message list was scrolled to in the last frame.
    pub fn reading_place(&self) -> ReadingPlace {
        self.reading_place
    }

    /// Calls off a [`Self::reveal_message`] that was not drawn yet.
    pub fn cancel_reveal(&mut self) {
        self.frame_commands.reveal_row = None;
    }

    /// Closes a sidebar the user opened, which in a narrow window covers the Conversation. A
    /// wide window shows it either way.
    pub fn leave_sidebar(&mut self) {
        if self.sidebar_open == Some(true) {
            self.sidebar_open = None;
        }
        // Closing the remove question must not bring the sidebar back.
        if self.sidebar_before_remove == Some(Some(true)) {
            self.sidebar_before_remove = Some(None);
        }
        self.drop_hidden_channel_menu();
    }

    /// Forgets an open Channel menu or customization popover once its Channel or the sidebar is
    /// gone, so that the overlay does not come back with them and take focus.
    pub(crate) fn drop_hidden_channel_menu(&mut self) {
        let Some(id) = self
            .channel_menu()
            .or_else(|| self.channel_customize().map(|c| c.channel_id))
        else {
            return;
        };
        if !self.sidebar_open.unwrap_or(!self.narrow_window)
            || !self.sidebar.channels.iter().any(|c| c.id == id)
        {
            self.close_overlay();
        }
    }

    /// Takes back the question about removing an Organization, and puts the sidebar back as it was
    /// before the switcher showed the question.
    pub(crate) fn close_remove_question(&mut self) {
        self.confirm_remove = None;
        if let Some(prior) = self.sidebar_before_remove.take() {
            self.sidebar_open = prior;
        }
    }

    /// Whether the sidebar is drawn in place of the Conversation.
    pub(crate) fn sidebar_covers_conversation(&self) -> bool {
        self.narrow_window && self.sidebar_open == Some(true) && !self.login.open
    }

    /// Whether the sidebar shows, with a question about removing the Organization in it.
    pub(crate) fn remove_question_shown(&self) -> bool {
        self.confirm_remove.is_some()
            && !self.login.open
            && self.sidebar_open.unwrap_or(!self.narrow_window)
    }

    /// Takes back a Delete button's question.
    pub(crate) fn cancel_delete(&mut self) {
        self.confirm_delete = None;
        self.messages_version = self.messages_version.wrapping_add(1);
    }

    /// Messages that scrolled into view while auto-mark-read was on, for `app` to mark read.
    pub fn drain_seen_messages(&mut self) -> Vec<MessageId> {
        std::mem::take(&mut self.pending_seen_messages)
    }

    /// Whether the main pane shows a feed of messages from many Conversations.
    pub fn is_feed_view(&self) -> bool {
        matches!(
            self.active_view,
            Some(
                ActiveView::CombinedFeed
                    | ActiveView::Starred
                    | ActiveView::Mentions
                    | ActiveView::Search { .. }
                    | ActiveView::AllOrganizationsSearch { .. }
            )
        )
    }

    /// Whether the main pane has no reply composer: the view of a Channel, the Unread view, the Inbox with no Direct
    /// Message open, and the read-only feeds, unless the user started a new Topic from the
    /// sidebar.
    pub fn hides_composer(&self) -> bool {
        if matches!(self.composer.mode, Some(ComposerMode::NewTopic { .. })) {
            return false;
        }
        matches!(
            self.active_view,
            Some(
                ActiveView::Channel(_)
                    | ActiveView::Unread
                    | ActiveView::Drafts
                    | ActiveView::Inbox { selected: None }
                    | ActiveView::Starred
                    | ActiveView::Mentions
                    | ActiveView::Search { .. }
                    | ActiveView::AllOrganizationsSearch { .. }
            )
        )
    }

    pub(crate) fn start_new_messages_at(&mut self, id: Option<MessageId>) {
        if self.new_messages_start != id {
            self.new_messages_start = id;
            let drawn_version = self.messages_version;
            self.messages_version = drawn_version.wrapping_add(1);
            let same_rows = self.last_visible_rows.as_mut();
            if let Some((version, _)) = same_rows.filter(|(v, _)| *v == drawn_version) {
                *version = self.messages_version;
            }
        }
    }

    fn messages_in_full_view(&self) -> Option<(usize, usize)> {
        if let Some(rows) = &self.visible_topics {
            let mut shown = self
                .conversation
                .topics
                .get(rows.fully_visible.clone())?
                .iter()
                .filter_map(ChannelTopicRow::message);
            let first = shown.next()?;
            return Some((first, shown.next_back().unwrap_or(first)));
        }
        let (_, rows) = self.last_visible_rows.as_ref()?;
        let load_older_rows = 1;
        let first = rows.fully_visible.start.max(load_older_rows) - load_older_rows;
        let last = rows.fully_visible.end.checked_sub(load_older_rows + 1)?;
        let last = last.min(self.conversation.messages.len().checked_sub(1)?);
        (first <= last).then_some((first, last))
    }

    /// Moves the selected message by `delta`, clamped to the list, and redraws the rows.
    pub fn move_message_selection(&mut self, delta: isize) {
        let n = self.conversation.messages.len();
        if n == 0 {
            return;
        }
        let next = match self.selected_message_index {
            None if delta < 0 => self.messages_in_full_view().map_or(n - 1, |(_, last)| last),
            None => self.messages_in_full_view().map_or(0, |(first, _)| first),
            Some(i) => i.saturating_add_signed(delta).min(n - 1),
        };
        if self.selected_message_index != Some(next) {
            self.selected_message_index = Some(next);
            self.messages_version = self.messages_version.wrapping_add(1);
        }
    }

    /// Records the message list's visible rows and, with auto-mark-read on, queues the unread
    /// messages among them. Only a Conversation or a feed view records rows. Returns what the
    /// host has to hear about.
    pub(crate) fn record_visible_rows(&mut self, rows: VisibleRows) -> RowsNoted {
        if self.conversation.key.is_none() && !self.is_feed_view() {
            return RowsNoted::default();
        }
        let seen_queued = self.queue_visible_rows(&rows);
        // The compact list draws no message body, so it needs none of their pictures.
        let on_screen = if self.lists_compactly() {
            Vec::new()
        } else {
            rows.overlapping
                .clone()
                .filter_map(|i| i.checked_sub(1))
                .collect()
        };
        let media_needed = self.note_media_on_screen(on_screen);
        self.reading_place = self.place_of(&rows);
        self.last_visible_rows = Some((self.messages_version, rows));
        self.visible_rows_moved = false;
        RowsNoted {
            seen_queued,
            media_needed,
        }
    }

    /// Records the Topics on screen in the view of a Channel. The messages under them do not count
    /// as read: a long one is cut, and the Topic goes on after it. Returns what
    /// [`Self::note_media_on_screen`] does.
    pub(crate) fn note_visible_topics(&mut self, rows: VisibleRows) -> bool {
        let topics = &self.conversation.topics;
        let shown = topics.get(rows.overlapping.clone()).unwrap_or_default();
        // The compact list draws no message, so it needs none of their pictures.
        let messages = if self.shared.prefs.compact_topics {
            Vec::new()
        } else {
            shown.iter().filter_map(ChannelTopicRow::message).collect()
        };
        self.visible_topics = Some(rows);
        self.note_media_on_screen(messages)
    }

    fn place_of(&self, rows: &VisibleRows) -> ReadingPlace {
        // Row 0 is the "Load older" row, so the last message has the row `messages.len()`.
        let messages = &self.conversation.messages;
        let last = messages.len();
        if rows.fully_visible.contains(&last) || rows.overlapping.start >= last {
            return ReadingPlace::Latest;
        }
        let first = if rows.fully_visible.is_empty() {
            rows.overlapping.start
        } else {
            rows.fully_visible.start
        };
        messages
            .get(first.saturating_sub(1))
            .map_or(ReadingPlace::Unknown, |m| ReadingPlace::At(m.id))
    }

    /// Queues the unread messages on screen again, as after turning auto-mark-read on or
    /// reconnecting, when the rows were last measured for the list as it is drawn now.
    pub fn recheck_visible_rows(&mut self) {
        if !self.auto_mark_read {
            return;
        }
        if let Some((version, rows)) = self.last_visible_rows.clone()
            && version == self.messages_version
        {
            self.queue_visible_rows(&rows);
        }
    }

    /// Queues every fully visible message, or a single message taller than the viewport. Row
    /// 0 is the "Load older" row, so it never counts. Neither do other Accounts' messages, whose
    /// IDs would be taken for the active Account's.
    fn queue_visible_rows(&mut self, rows: &VisibleRows) -> bool {
        if !self.auto_mark_read
            || self.lists_compactly()
            || self.active_view == Some(ActiveView::CombinedFeed)
        {
            return false;
        }
        let full = rows.fully_visible.start.max(1)..rows.fully_visible.end.max(1);
        let overlap = rows.overlapping.start.max(1)..rows.overlapping.end.max(1);
        let range = if full.is_empty() && overlap.len() == 1 {
            overlap
        } else {
            full
        };
        let before = self.pending_seen_messages.len();
        for i in range {
            if let Some(m) = self.conversation.messages.get(i - 1)
                && !m.is_foreign()
                && m.unread
                && !self.pending_seen_messages.contains(&m.id)
            {
                self.pending_seen_messages.push(m.id);
            }
        }
        self.pending_seen_messages.len() > before
    }

    fn project_sidebar(&mut self, acct: &AccountState, now_ms: u64) -> SidebarView {
        let active = acct.active_conversation.as_ref();
        let unsent: HashSet<&ConversationKey> = acct
            .outbox
            .iter()
            .filter(|e| OutboxStatus::of(&e.state, acct.connection).is_unsent())
            .map(|e| &e.conversation)
            .collect();
        let unlisted = unlisted_with_undelivered(acct);
        let mut channels: Vec<_> = acct.channels.values().filter(|c| c.subscribed).collect();
        channels.sort_by_cached_key(|c| (!c.pinned, c.name.to_lowercase()));
        let channels = channels
            .into_iter()
            .map(|c| ChannelRow {
                id: c.id,
                name: c.name.clone(),
                unread: acct.unread.channel_unread_count(c.id),
                muted: c.muted,
                color: c.color.clone(),
                expanded: !self.is_channel_collapsed(&acct.id, c.id),
                topics: unlisted
                    .iter()
                    .filter_map(|key| match key {
                        ConversationKey::ChannelTopic { channel_id, topic }
                            if *channel_id == c.id =>
                        {
                            Some(topic)
                        }
                        _ => None,
                    })
                    .chain(
                        acct.topics
                            .get(&c.id)
                            .into_iter()
                            .flatten()
                            .map(|t| &t.name),
                    )
                    .map(|name| {
                        let key = ConversationKey::channel_topic(c.id, name.clone());
                        TopicRow {
                            name: name.clone(),
                            unread: acct.unread.topic_unread_count(c.id, name),
                            muted: acct.unread.is_topic_muted(c.id, name),
                            active: active == Some(&key),
                            has_unsent: unsent.contains(&key),
                        }
                    })
                    .collect(),
            })
            .collect();
        let listed_dms = acct.dm_conversations.iter();
        let direct_messages: Vec<DmRow> = unlisted
            .iter()
            .map(|key| (*key, None, MessageId(0)))
            .chain(listed_dms.map(|dm| (&dm.key, dm.preview.as_ref(), dm.max_message_id)))
            .filter_map(|(key, preview, max_message_id)| {
                let ConversationKey::DirectMessage(users) = key else {
                    return None;
                };
                let tr = self.tr();
                let label = dm_label(acct, tr, users);
                let person = only_person(users, acct.user_id);
                let is_group = person.is_none();
                let pinned = acct.dm_inbox_flags.pinned.contains(key);
                let archived = acct.dm_inbox_flags.archived.contains(key);
                let muted = acct.dm_inbox_flags.muted.contains(key);
                Some(DmRow {
                    initials: match person {
                        Some(id) => initials(user_name(acct, tr, id)),
                        None => group_initials(&label),
                    },
                    label,
                    unread: acct.unread.dm_unread_count(users),
                    active: active == Some(key),
                    avatar_url: person.and_then(|id| self.avatar_url(acct, id)),
                    is_group,
                    presence: person
                        .filter(|_| !acct.presence_disabled)
                        .map(|id| acct.presence_status(id, now_ms)),
                    preview_snippet: preview
                        .map(|p| p.preview_text.clone())
                        .filter(|text| !text.is_empty()),
                    preview_text: preview.and_then(|p| preview_line(acct, tr, is_group, p)),
                    last_timestamp: preview.map(|p| p.timestamp),
                    max_message_id,
                    // The preview can be older than the latest message until it is
                    // fetched, and then says nothing about who sent that one.
                    last_sender_id: preview
                        .filter(|p| p.message_id == max_message_id)
                        .map(|p| p.sender_id),
                    has_unsent: unsent.contains(key),
                    pinned,
                    archived,
                    muted,
                    key: key.clone(),
                })
            })
            .collect();
        let (people, total_people) = self.sidebar_people(acct.user_id, &direct_messages, active);
        SidebarView {
            organization_name: acct.realm_name.clone(),
            channels,
            direct_messages,
            dm_unread: acct.unread.dm_total_unread_count(),
            unread_count: acct.unread.total_unread_count(),
            people,
            total_people,
            presence_disabled: acct.presence_disabled,
            mention_count: acct.unread.mention_count(),
            starred_count: acct.starred_ids.len(),
            topics_failed: !acct.topics_errors.is_empty(),
        }
    }

    /// The Account of the Organization on screen.
    pub(crate) fn active_account(&self) -> Option<&AccountId> {
        self.organizations
            .iter()
            .find(|o| o.active)
            .map(|o| &o.account_id)
    }

    /// Whether the user collapsed `channel` in `account`'s sidebar.
    pub fn is_channel_collapsed(&self, account: &AccountId, channel: ChannelId) -> bool {
        self.collapsed_channels
            .get(account)
            .is_some_and(|c| c.contains(&channel))
    }

    /// Collapses or expands `channel` in the Organization on screen. Collapsing also closes the
    /// filter over its Topics.
    pub(crate) fn toggle_channel(&mut self, channel: ChannelId) {
        let Some(account) = self.active_account().cloned() else {
            return;
        };
        let collapsed = self.collapsed_channels.entry(account).or_default();
        let expanded = collapsed.remove(&channel);
        if !expanded {
            collapsed.insert(channel);
            self.channel_topic_filter
                .take_if(|f| f.channel_id == channel);
        }
        for row in &mut self.sidebar.channels {
            if row.id == channel {
                row.expanded = expanded;
            }
        }
    }

    /// Collapses or expands every Channel in the Organization on screen, whether it is listed now
    /// or not. Collapsing also folds the muted Channels, closes the filter over one Channel's
    /// Topics, and goes back to the newest Topics of each Channel, for when it is expanded again.
    /// Expanding leaves the muted Channels folded.
    pub(crate) fn set_all_channels_expanded(&mut self, expanded: bool) {
        let Some(account) = self.active_account().cloned() else {
            return;
        };
        let collapsed = self.collapsed_channels.entry(account.clone()).or_default();
        for row in &mut self.sidebar.channels {
            row.expanded = expanded;
            if expanded {
                collapsed.remove(&row.id);
            } else {
                collapsed.insert(row.id);
            }
        }
        if !expanded {
            self.expanded_all_topics.remove(&account);
            self.muted_channels_expanded.insert(account, false);
            self.channel_topic_filter = None;
        }
    }

    /// Stores decoded pixels for `url` and bumps `messages_version`, so message rows that are
    /// already mounted rebuild and swap their placeholder for the image. `decoded_bytes` is what
    /// the image holds in memory, all frames of an animation included; 0 counts four bytes a
    /// pixel.
    ///
    /// Over [`MEDIA_BYTE_CAP`], the images least recently inserted or on screen go first, then
    /// those on screen now, and those the open emoji picker lists go last. An image larger than
    /// the cap is not kept, and its message keeps the placeholder.
    ///
    /// An image that takes another size than its placeholder can set the row that
    /// [`PiluzViewState::take_scroll_anchor`] returns.
    pub fn insert_media(&mut self, url: String, pixels: Pixels, decoded_bytes: usize) {
        let across = self.image_sizes_across_the_top(&url);
        let chrome = self.media_outside_messages();
        self.media
            .insert(url.clone(), pixels, decoded_bytes, &chrome, MEDIA_BYTE_CAP);
        self.hold_if_resized(&url, &across);
        self.messages_version = self.messages_version.wrapping_add(1);
    }

    /// Records the size of the image at `url` as its file states it, before it is decoded. Bumps
    /// `messages_version` when a message on this view shows the image and its placeholder changes
    /// size, which it does not if the server gave its size. A size that draws the same as the known
    /// one, such as that of an image decoded smaller than its file, changes nothing.
    ///
    /// Can set the row that [`PiluzViewState::take_scroll_anchor`] returns, as
    /// [`PiluzViewState::insert_media`] does.
    pub fn note_media_dimensions(&mut self, url: &str, dimensions: (u32, u32)) {
        let drawn = |(w, h): (u32, u32)| fit_within(w as f32, h as f32, IMAGE_MAX);
        let same = self.media.dimensions(url).is_some_and(|known| {
            let (known, new) = (drawn(known), drawn(dimensions));
            (known.0 - new.0).abs() < 1.0 && (known.1 - new.1).abs() < 1.0
        });
        if same {
            return;
        }
        let across = self.image_sizes_across_the_top(url);
        let shown = self.image_sizes(&self.conversation.messages, url);
        if !self.media.store_dimensions(url, dimensions) {
            return;
        }
        if resized(&shown, &self.image_sizes(&self.conversation.messages, url)) {
            self.hold_if_resized(url, &across);
            self.messages_version = self.messages_version.wrapping_add(1);
        }
    }

    /// The sizes that `messages` draw the image at `url` with, in order. One in a link card or a
    /// line of text has no size until it is decoded, and an emoji never changes that of its line.
    fn image_sizes(&self, messages: &[MessageRow], url: &str) -> Vec<(f32, f32)> {
        let pixels = self.media.pixels(url).map(Pixels::size);
        let known = self.media.dimensions(url);
        let fit = |(w, h): (u32, u32), max| fit_within(w as f32, h as f32, max);
        let mut sizes = Vec::new();
        for m in messages.iter().filter(|m| !m.is_foreign()) {
            for_each_image(&m.body.blocks, &mut |src, image| {
                if src != url {
                    return;
                }
                sizes.push(match image {
                    ImageUse::Block { dimensions, .. } => pixels
                        .or(dimensions)
                        .or(known)
                        .map_or(UNKNOWN_IMAGE, |size| fit(size, IMAGE_MAX)),
                    ImageUse::LinkThumb => pixels.map_or((0.0, 0.0), |_| LINK_THUMB),
                    ImageUse::Inline => {
                        pixels.map_or((0.0, 0.0), |size| fit(size, INLINE_IMAGE_MAX))
                    }
                    ImageUse::Emoji => return,
                });
            });
        }
        sizes
    }

    /// The first message in view and the one below it, when the first starts above the view.
    fn rows_across_the_top(&self) -> Option<&[MessageRow]> {
        let (_, rows) = self.last_visible_rows.as_ref()?;
        // Row 0 is the "Load older" row.
        let first = rows.overlapping.start;
        // A row that has another below it in view ends in view, so it starts above the view
        // unless it is fully visible.
        let across =
            rows.overlapping.contains(&(first + 1)) && !rows.fully_visible.contains(&first);
        if !across || self.visible_rows_moved {
            return None;
        }
        let at = first.checked_sub(1)?;
        self.conversation.messages.get(at..at + 2)
    }

    /// The sizes that the row across the top edge draws the image at `url` with.
    fn image_sizes_across_the_top(&self, url: &str) -> Vec<(f32, f32)> {
        let rows = self.rows_across_the_top().unwrap_or_default();
        self.image_sizes(rows.get(..1).unwrap_or_default(), url)
    }

    /// Asks for the row below the one across the top edge to be held in place, if that one draws
    /// the image at `url` with other sizes than `before`.
    fn hold_if_resized(&mut self, url: &str, before: &[(f32, f32)]) {
        if resized(before, &self.image_sizes_across_the_top(url))
            && let Some([_, below]) = self.rows_across_the_top()
        {
            self.frame_commands.scroll_anchor = Some(below.list_key());
        }
    }

    /// The placeholder reason recorded for `url`, if any.
    pub fn media_placeholder(&self, url: &str) -> Option<MediaPlaceholder> {
        self.media.placeholder(url)
    }

    /// Clears all [`MediaPlaceholder::External`] entries so newly authorized emoji or avatar URLs
    /// are checked again on the next media pass.
    pub fn clear_external_media_placeholders(&mut self) {
        if self.media.clear_external_placeholders() {
            self.messages_version = self.messages_version.wrapping_add(1);
        }
    }

    /// Has the placeholder of the image at `url` say why it does not load. Bumps
    /// `messages_version` when that is a change.
    pub fn set_media_placeholder(&mut self, url: String, kind: MediaPlaceholder) {
        if self.media.set_placeholder(url, kind) {
            self.messages_version = self.messages_version.wrapping_add(1);
        }
    }

    /// Has the placeholder of the image at `url` say again that it is loading.
    pub fn clear_media_placeholder(&mut self, url: &str) {
        if self.media.clear_placeholder(url) {
            self.messages_version = self.messages_version.wrapping_add(1);
        }
    }

    /// What the images in `media` hold in memory, as counted against [`MEDIA_BYTE_CAP`].
    pub fn media_bytes(&self) -> usize {
        self.media.total_bytes()
    }

    /// Drops the images no message on this view references any more, and why others among them do
    /// not load. The disk cache in `app` has the images if the user comes back, and
    /// `media` still keeps their remembered dimensions.
    pub(crate) fn prune_media(&mut self) {
        if self.media.is_empty()
            && self.media.over_cap_len() == 0
            && self.media.placeholders_len() == 0
        {
            return;
        }
        let referenced: BTreeSet<String> = self
            .all_media_slots()
            .into_iter()
            .map(|(url, _)| url)
            .collect();
        self.media.prune(&referenced);
    }

    /// The state another window starts from: what [`Self::adopt_shared`] copies, and how the user
    /// folded the sidebar. The caller projects the model into it.
    pub fn for_new_window(&self) -> Self {
        let mut view = Self {
            new_topics_seen: self.new_topics_seen.clone(),
            collapsed_channels: self.collapsed_channels.clone(),
            expanded_all_topics: self.expanded_all_topics.clone(),
            muted_channels_expanded: self.muted_channels_expanded.clone(),
            sidebar_people_expanded: self.sidebar_people_expanded.clone(),
            timestamp_tz: self.timestamp_tz,
            timestamp_now_secs: self.timestamp_now_secs,
            ..Self::default()
        };
        view.adopt_shared(self);
        view
    }

    /// Copies from `main`, the view of the main window, what every window shows alike but the model
    /// does not hold: the saved preferences, the resolved locale, the logos, who has to sign in
    /// again, the update notice, and who handles `zulip://` links.
    pub fn adopt_shared(&mut self, main: &Self) {
        let font_changed = self.shared.prefs.font_family != main.shared.prefs.font_family;
        let mode_changed = self.shared.prefs.theme_mode != main.shared.prefs.theme_mode;
        let locale_changed = self.shared.locale != main.shared.locale;
        self.shared.clone_from(&main.shared);
        if font_changed {
            self.frame_commands.font_families = Some(self.font_family_css());
        }
        if mode_changed {
            self.frame_commands.color_scheme = Some(self.color_scheme());
        }
        if locale_changed {
            self.tr_cached = Tr::new(&self.shared.locale);
            self.messages_version = self.messages_version.wrapping_add(1);
        }
    }

    /// Hands what the user asked for in this window, but that the main window carries out, to
    /// `main`: changed settings, update actions, `zulip://` handler changes, and the login form.
    /// Returns whether the main window has to come forward for the form.
    pub fn hand_over_to_main(&mut self, main: &mut Self) -> bool {
        let forwarded = self.take_intents_matching(HostIntent::routes_to_main);
        main.pending_intents.extend(forwarded);
        if !self.login.open {
            return false;
        }
        let form = std::mem::take(&mut self.login);
        // A sign-in under way keeps its form.
        if !main.login.submitting && main.login.sso_in_progress.is_none() {
            if form.reauth {
                main.open_login_for(&form.realm_url.text);
            } else {
                main.open_login();
                main.login.error = None;
            }
        }
        true
    }

    /// Stops saying why the update is not installed. The release is still offered, except after a
    /// rollback.
    pub fn dismiss_update_error(&mut self) {
        let Some(update) = &mut self.shared.available_update else {
            return;
        };
        match update.install {
            UpdateInstall::RolledBack => {
                self.shared.dismissed_rollback = Some(update.version.clone());
            }
            UpdateInstall::RestartFailed => update.install = UpdateInstall::Ready,
            UpdateInstall::Failed => update.install = UpdateInstall::Available,
            _ => {}
        }
    }

    /// Drops every piece of per-Account UI state kept outside `AppState`.
    pub fn forget_account(&mut self, id: &AccountId) {
        self.shared.sign_in_required.remove(id);
        self.shared.org_icons.remove(id);
        self.collapsed_channels.remove(id);
        self.new_topics_seen.remove(id);
        self.expanded_all_topics.remove(id);
        self.muted_channels_expanded.remove(id);
        self.sidebar_people_expanded.remove(id);
        self.pending_intents
            .retain(|i| !matches!(i, HostIntent::Upload(u) if u.account == *id));
        self.open_foreign_spoilers.retain(|(acct, _, _)| acct != id);
    }

    /// Forgets every decoded image, the sizes of images, and why others do not load. Returns
    /// whether any of it was drawn.
    pub(crate) fn clear_media(&mut self) -> bool {
        self.media.clear()
    }

    /// Marks the images of the `messages` on screen, by index, as used now. Returns whether one dropped for
    /// the cap is asked for again that the last rows did not ask for.
    fn note_media_on_screen(&mut self, messages: Vec<usize>) -> bool {
        let urls: BTreeSet<String> = messages
            .into_iter()
            .filter_map(|i| self.conversation.messages.get(i))
            .flat_map(|m| message_media_slots(m).into_iter().map(|(url, _)| url))
            .collect();
        let chrome = self.media_outside_messages();
        self.media.note_on_screen(urls, &chrome, MEDIA_BYTE_CAP)
    }

    /// The images dropped for [`MEDIA_BYTE_CAP`] that would stay if they were decoded again:
    /// those in the open emoji picker and the Inbox's list, then those on screen, as long as they
    /// fit beside the images of either kind that are still decoded.
    fn wanted_over_cap(&self) -> BTreeSet<String> {
        let chrome = self.media_outside_messages();
        self.media.wanted_over_cap(&chrome, MEDIA_BYTE_CAP)
    }

    /// Whether an image dropped for [`MEDIA_BYTE_CAP`] is in
    /// [`PiluzViewState::referenced_media_urls`] again, waiting to be decoded.
    pub fn wants_dropped_media(&self) -> bool {
        !self.wanted_over_cap().is_empty()
    }

    /// Whether any message in the open view has a formula, displayed or inline.
    pub fn has_math(&self) -> bool {
        self.conversation
            .messages
            .iter()
            .any(|m| blocks_have_math(&m.body.blocks))
    }

    /// Every image URL the open Conversation's messages reference, each once, in message
    /// order: block images, link preview thumbnails, custom emoji, inline images, and custom
    /// emoji reactions. While the emoji picker is open, the custom emoji it lists follow. The
    /// spinner Zulip sends until a thumbnail is ready is left out. The avatars that the Inbox's list
    /// and the user's own profile surfaces (sidebar footer, OwnStatus dialog, and Settings) draw
    /// come first.
    ///
    /// Images dropped for [`MEDIA_BYTE_CAP`] are left out until their message is on screen or
    /// the picker lists them, or `app` would decode them again on every event. Even then, one
    /// that would not fit beside the others on screen stays out.
    pub fn referenced_media_urls(&self) -> Vec<String> {
        self.referenced_media_slots()
            .into_iter()
            .map(|(url, _)| url)
            .collect()
    }

    /// Referenced image URLs paired with the largest [`MediaSlot`] each URL needs.
    pub fn referenced_media_slots(&self) -> Vec<(String, MediaSlot)> {
        let wanted = self.wanted_over_cap();
        let mut slots = self.all_media_slots();
        slots.retain(|(url, _)| !self.media.is_over_cap(url) || wanted.contains(url));
        slots
    }

    /// The images of the emoji the open picker lists, in the picker's order.
    fn picker_media_urls(&self) -> Vec<String> {
        self.picker_emoji()
            .iter()
            .filter_map(EmojiEntry::image_url)
            .map(str::to_owned)
            .collect()
    }

    /// The images drawn beside the messages: those in the open emoji picker, the avatars of the
    /// Inbox's list, and the signed-in user's own avatar when not replaced by a local preset. They
    /// are small, and no message on screen should push them out.
    fn media_outside_messages(&self) -> BTreeSet<String> {
        let mut urls: BTreeSet<String> = self.picker_media_urls().into_iter().collect();
        urls.extend(self.shown_avatar_urls());
        if let Some(viewer) = self.image_viewer() {
            urls.extend([viewer.preview.clone(), viewer.full.clone()]);
        }
        urls
    }

    /// [`PiluzViewState::referenced_media_urls`], including the images dropped for the cap.
    fn all_media_slots(&self) -> Vec<(String, MediaSlot)> {
        let mut out: Vec<(String, MediaSlot)> = Vec::new();
        let mut index: HashMap<String, usize> = HashMap::new();
        let mut push = |url: String, slot: MediaSlot| {
            if let Some(&at) = index.get(&url) {
                if slot > out[at].1 {
                    out[at].1 = slot;
                }
            } else {
                index.insert(url.clone(), out.len());
                out.push((url, slot));
            }
        };
        for url in self.shown_avatar_urls() {
            push(url, MediaSlot::Avatar);
        }
        for msg in &self.conversation.messages {
            for (url, slot) in message_media_slots(msg) {
                push(url, slot);
            }
        }
        for url in self.picker_media_urls() {
            push(url, MediaSlot::Emoji);
        }
        // The preview too: its message can leave the list while the viewer is open.
        if let Some(viewer) = self.image_viewer() {
            push(viewer.preview.clone(), MediaSlot::BlockImage);
            push(viewer.full.clone(), MediaSlot::Viewer);
        }
        out
    }
}

/// The image URLs in one message paired with their display slots. None for another Account's
/// message: each Organization decides which URLs may load.
fn message_media_slots(m: &MessageRow) -> Vec<(String, MediaSlot)> {
    let mut out = Vec::new();
    if m.is_foreign() {
        return out;
    }
    let mut add = |url: &str, slot: MediaSlot| {
        if !url.is_empty() {
            out.push((url.to_owned(), slot));
        }
    };
    for_each_image(&m.body.blocks, &mut |url, image| {
        let slot = match image {
            // The spinner is not worth fetching.
            ImageUse::Block {
                placeholder: true, ..
            } => return,
            ImageUse::Block { .. } => MediaSlot::BlockImage,
            ImageUse::LinkThumb => MediaSlot::LinkThumb,
            ImageUse::Inline => MediaSlot::InlineImage,
            ImageUse::Emoji => MediaSlot::Emoji,
        };
        add(url, slot);
    });
    for url in m.reactions.iter().filter_map(|r| r.image_url.as_deref()) {
        add(url, MediaSlot::Emoji);
    }
    out
}

fn blocks_have_math(blocks: &[Block]) -> bool {
    blocks.iter().any(|block| match block {
        Block::MathDisplay { .. } => true,
        Block::Paragraph(inlines) | Block::Heading { inlines, .. } => inlines_have_math(inlines),
        Block::Quote(inner) => blocks_have_math(inner),
        Block::List { items, .. } => items.iter().any(|item| blocks_have_math(item)),
        Block::Table { headers, rows } => headers
            .iter()
            .chain(rows.iter().flatten())
            .any(|cell| inlines_have_math(cell)),
        Block::Spoiler { header, content } => {
            inlines_have_math(header) || blocks_have_math(content)
        }
        _ => false,
    })
}

fn inlines_have_math(inlines: &[Inline]) -> bool {
    inlines.iter().any(|inline| match inline {
        Inline::MathInline { .. } => true,
        Inline::Bold(c) | Inline::Italic(c) | Inline::Strike(c) => inlines_have_math(c),
        Inline::Link { content, .. } => inlines_have_math(content),
        _ => false,
    })
}

/// The one other person in a Direct Message with `users`, or the current user in a self-DM. `None`
/// for a group.
pub(crate) fn only_person(users: &[UserId], me: Option<UserId>) -> Option<UserId> {
    let mut others = users.iter().copied().filter(|u| Some(*u) != me);
    match (others.next(), others.next()) {
        (Some(other), None) => Some(other),
        (None, _) => me,
        (Some(_), Some(_)) => None,
    }
}

/// A Topic's name as the user reads it. Zulip's unnamed Topic, whose name is empty on the wire and
/// in a [`ConversationKey`], reads "general chat".
pub(crate) fn display_topic(tr: Tr, topic: &str) -> &str {
    if topic.is_empty() {
        t!(tr, "topic.empty")
    } else {
        topic
    }
}

/// `#channel › topic` for a Channel Topic, or the Direct Message label.
fn conversation_label(acct: &AccountState, tr: Tr, key: &ConversationKey) -> String {
    match key {
        ConversationKey::ChannelTopic { channel_id, topic } => {
            let channel = channel_label(acct, tr, *channel_id);
            format!("{channel} › {}", display_topic(tr, topic))
        }
        ConversationKey::DirectMessage(users) => dm_label(acct, tr, users),
    }
}

fn channel_label(acct: &AccountState, tr: Tr, id: ChannelId) -> String {
    let channel = acct.channels.get(&id);
    let name = channel.map_or(t!(tr, "people.unknown_channel"), |c| c.name.as_str());
    format!("#{name}")
}

const REACTOR_NAMES_SHOWN: usize = 20;

fn reactor_names(acct: &AccountState, tr: Tr, user_ids: &[UserId]) -> String {
    let (me, others): (Vec<UserId>, Vec<UserId>) =
        user_ids.iter().partition(|id| acct.user_id == Some(**id));
    let mut names: Vec<String> = me
        .iter()
        .map(|_| t!(tr, "people.you").to_owned())
        .chain(others.iter().map(|id| user_name(acct, tr, *id).to_owned()))
        .take(REACTOR_NAMES_SHOWN)
        .collect();
    let hidden = user_ids.len() - names.len();
    if hidden > 0 {
        names.push(format!("+{hidden}"));
    }
    names.join(", ")
}

fn project_message(acct: &AccountState, tr: Tr, m: &MessageView) -> MessageRow {
    MessageRow {
        id: m.id,
        sender_id: m.sender_id,
        is_mine: acct.user_id == Some(m.sender_id),
        sender: m.sender_name.clone(),
        timestamp: m.timestamp,
        body: m.body.clone(),
        widget: m.widget.clone(),
        last_edit_timestamp: m.last_edit_timestamp,
        reactions: m
            .reactions
            .iter()
            .map(|r| ReactionPill {
                emoji_name: r.emoji_name.clone(),
                emoji_code: r.emoji_code.clone(),
                reaction_type: r.reaction_type.clone(),
                image_url: acct.resolve_custom_emoji_url(
                    &r.reaction_type,
                    &r.emoji_code,
                    &r.emoji_name,
                ),
                count: r.user_ids.len(),
                reacted_by_me: acct.user_id.is_some_and(|me| r.user_ids.contains(&me)),
                reactors: reactor_names(acct, tr, &r.user_ids),
            })
            .collect(),
        starred: acct.starred_ids.contains(&m.id),
        unread: acct.unread.is_unread(m.id),
        conversation: m.conversation.clone(),
        conversation_label: conversation_label(acct, tr, &m.conversation),
        origin: None,
    }
}

/// The Organization's name, followed by the Account's own user when another Account has the same
/// Organization name or server: `Acme (Ana)`.
fn disambiguated_org_name(app: &AppState, acct: &AccountState) -> String {
    let org = acct.organization_name();
    let shared = app.accounts.iter().any(|other| {
        other.id != acct.id
            && (other.organization_name() == org || other.realm_url == acct.realm_url)
    });
    let user = acct
        .user_id
        .filter(|_| shared)
        .and_then(|id| acct.users.get(&id))
        .map(|u| u.full_name.trim())
        .filter(|name| !name.is_empty());
    match user {
        Some(user) => format!("{org} ({user})"),
        None => org.to_owned(),
    }
}

/// The Organizations of an all-Organizations search that show cached messages only, because they are
/// offline or their server did not answer. `Debug` leaves out the names.
#[derive(Clone, Default, PartialEq, Eq)]
pub enum CachedOrgs {
    #[default]
    None,
    /// These, as their rows would name them.
    Some(Vec<String>),
    All,
}

impl fmt::Debug for CachedOrgs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::None => f.write_str("None"),
            Self::Some(names) => write!(f, "Some({})", names.len()),
            Self::All => f.write_str("All"),
        }
    }
}

/// Where the results of the search on screen come from, as far as the user should know.
#[derive(Default)]
struct SearchSources {
    ignored_operators: bool,
    needs_server: bool,
    cached: CachedOrgs,
    skipped: Vec<String>,
}

impl SearchSources {
    /// The search in the view of `acct`, if there is one.
    fn of(app: &AppState, acct: &AccountState) -> Self {
        let query = match &acct.active_view {
            Some(ActiveView::Search { query }) if acct.search_is_local => {
                let parsed = parse_search_query(query, acct);
                return Self {
                    ignored_operators: parsed.ignored_operators,
                    needs_server: parsed.ignored_operators && !parsed.searches_cache(),
                    ..Self::default()
                };
            }
            Some(ActiveView::AllOrganizationsSearch { query }) => query,
            _ => return Self::default(),
        };
        let mut found = Self::default();
        let mut cached = Vec::new();
        let mut unsearchable = 0;
        for org in &app.accounts {
            if !acct.all_org_server(&org.id).uses_cache() {
                continue;
            }
            let parsed = parse_search_query(query, org);
            found.ignored_operators |= parsed.ignored_operators;
            let needs_server = parsed.ignored_operators && !parsed.searches_cache();
            unsearchable += usize::from(needs_server);
            let name = disambiguated_org_name(app, org);
            if needs_server || acct.all_org_skipped.contains(&org.id) {
                found.skipped.push(name);
            } else {
                cached.push(name);
            }
        }
        if unsearchable == app.accounts.len() {
            // The empty pane says what to do about it.
            found.needs_server = true;
            found.skipped.clear();
        }
        found.cached = match cached.len() {
            0 => CachedOrgs::None,
            n if n == app.accounts.len() => CachedOrgs::All,
            _ => CachedOrgs::Some(cached),
        };
        found
    }
}

/// The rows of an all-Organizations search in the view of `active`, newest last like every other
/// message list. Names, stars, and unread marks are those of each hit's own Account.
fn project_hits(app: &AppState, active: &AccountState, tr: Tr) -> Vec<MessageRow> {
    let names: BTreeMap<&AccountId, String> = app
        .accounts
        .iter()
        .map(|a| (&a.id, disambiguated_org_name(app, a)))
        .collect();
    active
        .all_org_hits
        .iter()
        .rev()
        .filter_map(|hit| {
            let acct = app.account(&hit.account_id)?;
            let organization = names.get(&hit.account_id)?.clone();
            let row = project_message(acct, tr, &hit.message);
            Some(MessageRow {
                conversation_label: format!("{organization} · {}", row.conversation_label),
                origin: Some(HitOrigin {
                    account: acct.id.clone(),
                    organization,
                    user: acct.user_id,
                    foreign: acct.id != active.id,
                }),
                ..row
            })
        })
        .collect()
}

/// The title of a virtual view's pane header.
pub(crate) fn view_title(tr: Tr, view: &ActiveView) -> &'static str {
    match view {
        ActiveView::Inbox { .. } => t!(tr, "view.inbox"),
        ActiveView::Unread => t!(tr, "view.unread"),
        ActiveView::Drafts => t!(tr, "view.drafts"),
        ActiveView::CombinedFeed => t!(tr, "view.feed"),
        ActiveView::Starred => t!(tr, "view.starred_title"),
        ActiveView::Mentions => t!(tr, "view.mentions"),
        ActiveView::Search { .. } | ActiveView::AllOrganizationsSearch { .. } => {
            t!(tr, "view.search_title")
        }
        // Named after the Channel, by [`ConversationView::title`].
        ActiveView::Conversation(_) | ActiveView::Channel(_) => "",
    }
}

/// The view of `channel`: its Topics with the first messages that are loaded.
fn project_channel(acct: &AccountState, tr: Tr, channel: ChannelId) -> ConversationView {
    let mut view = ConversationView {
        title: channel_label(acct, tr, channel),
        unread: acct.unread.channel_unread_count(channel),
        channel_muted: acct.channels.get(&channel).is_some_and(|c| c.muted),
        ..ConversationView::default()
    };
    let Some(topics) = acct
        .topics
        .get(&channel)
        .filter(|_| acct.channels.get(&channel).is_some_and(|c| c.subscribed))
    else {
        return view;
    };
    view.topics_known = true;
    for topic in topics {
        let muted = acct.unread.is_topic_muted(channel, &topic.name);
        let start = match acct.topic_starts.get(channel, &topic.name) {
            TopicStart::Message(message) => {
                view.messages.push(project_message(acct, tr, message));
                RowStart::Message(view.messages.len() - 1)
            }
            TopicStart::Empty => RowStart::Empty,
            TopicStart::Failed => {
                view.load_failed = true;
                RowStart::Failed
            }
            TopicStart::Unknown => RowStart::Unknown,
        };
        view.topics.push(ChannelTopicRow {
            topic: topic.name.clone(),
            unread: if muted {
                0
            } else {
                acct.unread.topic_unread_count(channel, &topic.name)
            },
            muted,
            start,
            needs_start: acct.topic_starts.needs_fetch(channel, &topic.name),
        });
    }
    view
}

/// Keeps only the last message of each Conversation in `messages`, plus `keep` (for an open edit
/// box), preserving order.
fn latest_per_conversation(messages: &[MessageView], keep: Option<MessageId>) -> Vec<&MessageView> {
    let mut seen = HashSet::new();
    let mut latest: Vec<&MessageView> = messages
        .iter()
        .rev()
        .filter(|m| seen.insert(feed_conversation_key(&m.conversation)) || Some(m.id) == keep)
        .collect();
    latest.reverse();
    latest
}

fn project_conversation(app: &AppState, acct: &AccountState, tr: Tr) -> ConversationView {
    match &acct.active_view {
        Some(ActiveView::Channel(channel)) => return project_channel(acct, tr, *channel),
        Some(
            view @ (ActiveView::Unread | ActiveView::Drafts | ActiveView::Inbox { selected: None }),
        ) => {
            return ConversationView {
                title: view_title(tr, view).to_owned(),
                ..ConversationView::default()
            };
        }
        Some(view @ ActiveView::CombinedFeed) => {
            let keep = acct.editing.as_ref().map(|e| e.message_id);
            let messages: Vec<MessageRow> = latest_per_conversation(&acct.feed_messages, keep)
                .into_iter()
                .map(|m| project_message(acct, tr, m))
                .collect();
            let has_older = !acct.feed_found_oldest && !acct.feed_messages.is_empty();
            return ConversationView {
                title: view_title(tr, view).to_owned(),
                messages,
                has_older,
                found_oldest: acct.feed_found_oldest,
                load_failed: acct.feed_error.is_some(),
                ..ConversationView::default()
            };
        }
        Some(view @ (ActiveView::Starred | ActiveView::Mentions | ActiveView::Search { .. })) => {
            return ConversationView {
                title: view_title(tr, view).to_owned(),
                messages: acct
                    .feed_messages
                    .iter()
                    .map(|m| project_message(acct, tr, m))
                    .collect(),
                load_failed: acct.feed_error.is_some(),
                ..ConversationView::default()
            };
        }
        Some(view @ ActiveView::AllOrganizationsSearch { .. }) => {
            return ConversationView {
                title: view_title(tr, view).to_owned(),
                messages: project_hits(app, acct, tr),
                ..ConversationView::default()
            };
        }
        Some(ActiveView::Conversation(_) | ActiveView::Inbox { selected: Some(_) }) | None => {}
    }
    let title = acct
        .active_conversation
        .as_ref()
        .map(|key| conversation_label(acct, tr, key))
        .unwrap_or_default();
    let typing_label = acct
        .active_conversation
        .as_ref()
        .and_then(|conv| typing_label(acct, tr, conv));
    let unread = acct
        .active_conversation
        .as_ref()
        .map_or(0, |conv| acct.unread.unread_ids(conv).len());
    let (topic_muted, channel_muted) = match &acct.active_conversation {
        Some(ConversationKey::ChannelTopic { channel_id, topic }) => (
            acct.unread.is_topic_muted(*channel_id, topic),
            acct.channels.get(channel_id).is_some_and(|c| c.muted),
        ),
        _ => (false, false),
    };
    ConversationView {
        key: acct.active_conversation.clone(),
        title,
        messages: acct
            .messages
            .iter()
            .map(|m| project_message(acct, tr, m))
            .collect(),
        topics: Vec::new(),
        topics_known: false,
        outbox: project_outbox(acct, tr),
        typing_label,
        unread,
        topic_muted,
        channel_muted,
        has_older: acct.messages.conversation.is_some() && !acct.messages.found_oldest(),
        found_oldest: acct.messages.conversation.as_ref() == acct.active_conversation.as_ref()
            && acct.messages.found_oldest(),
        detached: acct.detached_from_live,
        load_failed: acct.history_error.is_some(),
    }
}

fn unlisted_with_undelivered(acct: &AccountState) -> Vec<&ConversationKey> {
    let is_listed = |conversation: &ConversationKey| match conversation {
        ConversationKey::ChannelTopic { channel_id, topic } => acct
            .topics
            .get(channel_id)
            .is_some_and(|topics| topics.iter().any(|t| t.name == *topic)),
        ConversationKey::DirectMessage(_) => acct
            .dm_conversations
            .iter()
            .any(|dm| dm.key == *conversation),
    };
    let mut newest_first: Vec<&ConversationKey> = Vec::new();
    for entry in acct.outbox.iter().rev() {
        let key = &entry.conversation;
        if !matches!(entry.state, OutboxState::Sent(_))
            && !newest_first.contains(&key)
            && !is_listed(key)
        {
            newest_first.push(key);
        }
    }
    newest_first
}

/// The messages on their way to the open Conversation. A list without the newest messages has no
/// place for them.
fn project_outbox(acct: &AccountState, tr: Tr) -> Vec<OutboxRow> {
    if acct.detached_from_live {
        return Vec::new();
    }
    let sender = acct
        .user_id
        .map_or(t!(tr, "people.unknown_user"), |id| user_name(acct, tr, id));
    acct.outbox
        .iter()
        .filter(|e| acct.active_conversation.as_ref() == Some(&e.conversation))
        .map(|e| OutboxRow {
            local_id: e.local_id.clone(),
            sender: sender.to_owned(),
            text: e.body.trim().to_owned(),
            timestamp: e.created_at,
            status: OutboxStatus::of(&e.state, acct.connection),
            can_cancel: e.can_cancel(),
        })
        .collect()
}

fn project_unread(acct: &AccountState, tr: Tr) -> Vec<UnreadRow> {
    acct.unread
        .inbox_entries()
        .into_iter()
        .map(|e| UnreadRow {
            label: conversation_label(acct, tr, &e.conversation),
            conversation: e.conversation,
            unread: e.unread_count,
            has_mention: e.has_mention,
            has_wildcard_mention: e.has_wildcard_mention,
        })
        .collect()
}

pub(crate) fn project_drafts(acct: &AccountState, tr: Tr) -> Vec<DraftRow> {
    acct.drafts
        .iter()
        .filter(|(_, text)| !text.0.trim().is_empty())
        .map(|(key, text)| DraftRow {
            key: key.clone(),
            label: match key {
                DraftKey::Conversation(conv) => conversation_label(acct, tr, conv),
                DraftKey::NewTopic { channel_id } => {
                    let named = acct.new_topic_names.get(channel_id);
                    let topic = named.map_or(t!(tr, "sidebar.new_topic"), String::as_str);
                    format!("{} › {topic}", channel_label(acct, tr, *channel_id))
                }
            },
            snippet: dm_preview_snippet(&text.0),
        })
        .collect()
}

/// Who is typing in `conv`, by name: one, two, or the first two and a count of the rest.
fn typing_label(acct: &AccountState, tr: Tr, conv: &ConversationKey) -> Option<String> {
    let typers = acct.active_typers(conv);
    let names: Vec<&str> = typers.iter().map(|u| user_name(acct, tr, *u)).collect();
    match names[..] {
        [] => None,
        [one] => Some(t!(tr, "typing.one", a = one)),
        [a, b] => Some(t!(tr, "typing.two", a = a, b = b)),
        [a, b, ref rest @ ..] => Some(t!(tr, "typing.many", a = a, b = b, count = rest.len())),
    }
}

/// Whether two lists of drawn sizes differ by a point or more somewhere.
fn resized(before: &[(f32, f32)], after: &[(f32, f32)]) -> bool {
    let differ =
        |a: &(f32, f32), b: &(f32, f32)| (a.0 - b.0).abs() >= 1.0 || (a.1 - b.1).abs() >= 1.0;
    before.len() != after.len() || before.iter().zip(after).any(|(a, b)| differ(a, b))
}

/// How a message draws an image.
#[derive(Clone, Copy)]
enum ImageUse {
    /// On its own, with the size that the server gave. `placeholder` says that it is the spinner
    /// Zulip sends in place of a pending thumbnail.
    Block {
        dimensions: Option<(u32, u32)>,
        placeholder: bool,
    },
    /// In a link card, once it is decoded.
    LinkThumb,
    /// In a line of text, once it is decoded.
    Inline,
    /// As a custom emoji, which is as high as the text it stands for.
    Emoji,
}

/// Calls `f` with the URL of every image in `blocks`, in order.
fn for_each_image(blocks: &[Block], f: &mut impl FnMut(&str, ImageUse)) {
    for block in blocks {
        match block {
            Block::Paragraph(inlines) | Block::Heading { inlines, .. } => {
                for_each_inline_image(inlines, f);
            }
            Block::Quote(inner) => for_each_image(inner, f),
            Block::List { items, .. } => {
                for item in items {
                    for_each_image(item, f);
                }
            }
            Block::Table { headers, rows } => {
                for cell in headers.iter().chain(rows.iter().flatten()) {
                    for_each_inline_image(cell, f);
                }
            }
            Block::Spoiler { header, content } => {
                for_each_inline_image(header, f);
                for_each_image(content, f);
            }
            Block::Image {
                src,
                dimensions,
                placeholder,
                ..
            } => f(
                src,
                ImageUse::Block {
                    dimensions: *dimensions,
                    placeholder: *placeholder,
                },
            ),
            Block::LinkEmbed {
                image_url: Some(url),
                ..
            } => f(url, ImageUse::LinkThumb),
            Block::CodeBlock { .. }
            | Block::Video { .. }
            | Block::Audio { .. }
            | Block::LinkEmbed { .. }
            | Block::MathDisplay { .. }
            | Block::Rule => {}
        }
    }
}

fn for_each_inline_image(inlines: &[Inline], f: &mut impl FnMut(&str, ImageUse)) {
    for inline in inlines {
        match inline {
            Inline::Bold(c) | Inline::Italic(c) | Inline::Strike(c) => {
                for_each_inline_image(c, f);
            }
            Inline::Link { content, .. } => for_each_inline_image(content, f),
            Inline::CustomEmoji { src, .. } => f(src, ImageUse::Emoji),
            Inline::InlineImage { src, .. } => f(src, ImageUse::Inline),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zmodel::{AccountState, ChannelSummary};

    #[test]
    fn empty_app_state_projects_offline_skeleton() {
        let view = PiluzViewState::from_app_state(&AppState::default());
        assert!(view.organizations.is_empty());
        assert!(!view.status.has_accounts);
        assert!(!view.login.open);
        assert_eq!(view.status.label(), "No Organization added");
    }

    #[test]
    fn open_login_if_empty_only_opens_without_organizations() {
        let mut view = PiluzViewState::from_app_state(&AppState::default());
        view.open_login_if_empty();
        assert!(view.login.open);
        let mut demo = PiluzViewState::demo_rich();
        demo.open_login_if_empty();
        assert!(!demo.login.open);
    }

    #[test]
    fn projects_active_account_sidebar() {
        let id = AccountId("a1".to_owned());
        let mut acct = AccountState::new(id.clone(), "https://chat.zune.test/");
        acct.realm_name = "Piluz Test".to_owned();
        acct.channels.insert(
            ChannelId(9),
            ChannelSummary {
                id: ChannelId(9),
                name: "general".to_owned(),
                subscribed: true,
                muted: false,
                pinned: false,
                color: None,
                description: String::new(),
                invite_only: false,
            },
        );
        let app = AppState {
            accounts: vec![acct],
            active_account: Some(id),
            now_ms: 0,
            unix_secs: 0,
        };
        let view = PiluzViewState::from_app_state(&app);
        assert_eq!(view.organizations[0].initials, "PT");
        assert!(view.organizations[0].active);
        assert_eq!(view.sidebar.channels[0].name, "general");
        assert!(view.sidebar.channels[0].expanded);
        assert_eq!(view.status.label(), "Offline");
    }

    /// An image of `side` by `side` pixels.
    fn square(side: u32) -> Pixels {
        Pixels::from_rgba(side, side, vec![0; side as usize * side as usize * 4])
    }

    /// A view whose messages, numbered from 1, each show one image: `u1`, `u2`, and so on.
    fn view_with_images(n: u64) -> PiluzViewState {
        let mut view = PiluzViewState::demo_rich();
        let template = view.conversation.messages[0].clone();
        view.conversation.messages = (1..=n)
            .map(|i| MessageRow {
                id: MessageId(i),
                body: Arc::new(RenderDoc {
                    blocks: vec![Block::Image {
                        src: format!("u{i}"),
                        href: None,
                        alt: String::new(),
                        dimensions: None,
                        placeholder: false,
                    }],
                }),
                ..template.clone()
            })
            .collect();
        view
    }

    /// Message `i` alone on screen, below the "Load older" row.
    fn showing(i: usize) -> VisibleRows {
        VisibleRows {
            overlapping: i..i + 1,
            fully_visible: i..i + 1,
        }
    }

    /// Eleven photos of 1280x1280 are 69 MiB, over [`MEDIA_BYTE_CAP`].
    #[test]
    fn photos_in_the_thread_leave_the_inbox_its_avatars() {
        let mut view = view_with_images(11);
        view.active_view = PiluzViewState::demo_dm_inbox().active_view;
        view.sidebar = PiluzViewState::demo_dm_inbox().sidebar;
        view.refresh_dm_inbox();
        view.dm_inbox_people.clear();
        for (i, dm) in view.sidebar.direct_messages.iter_mut().enumerate() {
            dm.avatar_url = Some(format!("avatar-{i}"));
        }
        let avatars = view.dm_inbox_avatar_urls();
        assert!(avatars.len() >= 6, "{avatars:?}");
        for url in &avatars {
            view.insert_media(url.clone(), square(80), 0);
        }
        for i in 1..=11 {
            view.note_media_on_screen(vec![i - 1]);
            view.insert_media(format!("u{i}"), square(1280), 0);
        }
        assert!(view.media_bytes() <= MEDIA_BYTE_CAP);
        for url in &avatars {
            assert!(view.media.contains(url), "{url} in {:?}", view.media.keys());
        }
        assert!(!view.media.contains("u1"), "a photo went");

        // An avatar that was dropped all the same is decoded again before a photo is.
        let chrome = view.media_outside_messages();
        view.media.enforce_cap(&chrome, 0);
        view.note_media_on_screen(vec![0]);
        let wanted = view.referenced_media_urls();
        for url in avatars.iter().chain([&"u1".to_owned()]) {
            assert!(wanted.contains(url), "{url} in {wanted:?}");
        }
        assert!(!wanted.contains(&"u2".to_owned()), "off screen");
    }

    #[test]
    fn projection_drops_images_no_message_references() {
        let mut app = crate::demo_app_state();
        let mut view = PiluzViewState::from_app_state(&app);
        let shown = view.referenced_media_urls();
        assert!(shown.len() > 1);
        for url in shown.iter().cloned().chain(["gone".to_owned()]) {
            view.insert_media(url, square(1), 0);
        }
        let version = view.messages_version;
        view.sync_from_app_state(&app);
        assert_eq!(view.media.len(), shown.len());
        assert!(!view.media.contains("gone"));
        assert_eq!(view.messages_version, version, "nothing drawn changed");

        // Another Conversation in the same Organization keeps none of them.
        let dm = ConversationKey::direct_message([UserId(10), UserId(8)]);
        app.accounts[0].active_conversation = Some(dm.clone());
        app.accounts[0].messages.reset(Some(dm));
        view.sync_from_app_state(&app);
        assert!(view.media.is_empty());
    }

    #[test]
    fn the_emoji_pickers_images_go_last_and_come_back_first() {
        let mut view = view_with_images(5);
        let emoji = |i: usize| format!("https://chat.zune.test/emoji/{i}.png");
        view.composer.sources.custom_emoji = (0..2)
            .map(|i| crate::CustomEmojiEntry {
                id: i.to_string(),
                name: format!("shipit{i}"),
                image_url: Some(emoji(i)),
            })
            .collect();
        view.open_emoji_picker(crate::EmojiPickerTarget::Composer);
        if let Some(picker) = &mut view.emoji_picker {
            picker.search.replace_text("shipit");
        }
        let listed: BTreeSet<String> = view.picker_media_urls().into_iter().collect();
        assert_eq!(listed, BTreeSet::from([emoji(0), emoji(1)]));

        view.insert_media(emoji(0), square(2048), 0);
        view.insert_media(emoji(1), square(2048), 0);
        view.record_visible_rows(showing(1));
        for i in 1..=5 {
            view.insert_media(format!("u{i}"), square(2048), 0);
        }
        assert!(view.media.contains(&emoji(0)) && view.media.contains(&emoji(1)));
        assert!(view.media.contains("u1"), "on screen");

        // Reopened after its images were dropped, the picker asks for them again.
        let picker = view.emoji_picker.take();
        view.insert_media("u2".to_owned(), square(2048), 0);
        view.insert_media("u3".to_owned(), square(2048), 0);
        view.insert_media("u4".to_owned(), square(2048), 0);
        assert!(!view.media.contains(&emoji(0)));
        assert!(!view.wants_dropped_media());
        view.emoji_picker = picker;
        assert!(view.wants_dropped_media());
        let urls = view.referenced_media_urls();
        assert!(urls.contains(&emoji(0)) && urls.contains(&emoji(1)));
    }

    #[test]
    fn media_placeholders_bump_version_only_on_real_changes() {
        let mut view = view_with_images(2);
        let v0 = view.messages_version;

        view.set_media_placeholder("u1".to_owned(), MediaPlaceholder::External);
        assert_eq!(view.messages_version, v0.wrapping_add(1));
        view.set_media_placeholder("u1".to_owned(), MediaPlaceholder::External);
        assert_eq!(view.messages_version, v0.wrapping_add(1));
        view.set_media_placeholder("u1".to_owned(), MediaPlaceholder::Unavailable);
        assert_eq!(view.messages_version, v0.wrapping_add(2));
        view.set_media_placeholder("u2".to_owned(), MediaPlaceholder::External);
        assert_eq!(view.messages_version, v0.wrapping_add(3));

        view.clear_external_media_placeholders();
        assert_eq!(view.messages_version, v0.wrapping_add(4));
        assert_eq!(view.media_placeholder("u2"), None);
        assert_eq!(
            view.media_placeholder("u1"),
            Some(MediaPlaceholder::Unavailable)
        );
        view.clear_external_media_placeholders();
        assert_eq!(view.messages_version, v0.wrapping_add(4));

        view.clear_media_placeholder("missing");
        assert_eq!(view.messages_version, v0.wrapping_add(4));
        view.clear_media_placeholder("u1");
        assert_eq!(view.messages_version, v0.wrapping_add(5));
        view.clear_media_placeholder("u1");
        assert_eq!(view.messages_version, v0.wrapping_add(5));
    }

    #[test]
    fn forget_account_prunes_open_foreign_spoilers_and_per_account_maps() {
        use crate::composer::PendingUpload;
        let mut view = PiluzViewState::default();
        let a = AccountId("a".to_owned());
        let b = AccountId("b".to_owned());
        let key = zmodel::DraftKey::Conversation(ConversationKey::channel_topic(ChannelId(5), "t"));
        for id in [&a, &b] {
            view.shared.sign_in_required.insert(
                id.clone(),
                SignInPrompt {
                    realm_url: "https://chat.zune.test".to_owned(),
                    reason: SignInReason::AuthRejected,
                },
            );
            view.shared
                .org_icons
                .insert(id.clone(), Pixels::from_rgba(1, 1, vec![0, 0, 0, 255]));
            view.collapsed_channels
                .insert(id.clone(), BTreeSet::from([ChannelId(5)]));
            view.expanded_all_topics
                .insert(id.clone(), BTreeSet::from([ChannelId(5)]));
            view.muted_channels_expanded.insert(id.clone(), true);
            view.sidebar_people_expanded.insert(id.clone(), true);
            view.push_intent(HostIntent::Upload(PendingUpload {
                account: id.clone(),
                key: key.clone(),
                path: std::path::PathBuf::from("a.png"),
            }));
            view.open_foreign_spoilers
                .insert((id.clone(), MessageId(1), 0));
        }

        view.forget_account(&a);
        assert!(!view.shared.sign_in_required.contains_key(&a));
        assert!(!view.shared.org_icons.contains_key(&a));
        assert!(!view.collapsed_channels.contains_key(&a));
        assert!(!view.expanded_all_topics.contains_key(&a));
        assert!(!view.muted_channels_expanded.contains_key(&a));
        assert!(!view.sidebar_people_expanded.contains_key(&a));
        assert!(
            view.pending_intents()
                .iter()
                .all(|i| !matches!(i, HostIntent::Upload(u) if u.account == a))
        );
        assert!(
            view.open_foreign_spoilers
                .iter()
                .all(|(acct, _, _)| acct != &a)
        );

        assert!(view.shared.sign_in_required.contains_key(&b));
        assert!(view.shared.org_icons.contains_key(&b));
        assert!(view.collapsed_channels.contains_key(&b));
        assert!(view.expanded_all_topics.contains_key(&b));
        assert!(view.muted_channels_expanded.contains_key(&b));
        assert!(view.sidebar_people_expanded.contains_key(&b));
        assert!(
            view.pending_intents()
                .iter()
                .any(|i| matches!(i, HostIntent::Upload(u) if u.account == b))
        );
        assert!(
            view.open_foreign_spoilers
                .iter()
                .any(|(acct, _, _)| acct == &b)
        );
    }

    #[test]
    fn login_submission_trims_and_requires_every_field() {
        let mut form = LoginFormState {
            realm_url: TextEdit::new("  https://chat.zune.test/ "),
            email: TextEdit::new(" owner@zune.test\n"),
            ..LoginFormState::default()
        };
        assert_eq!(form.submission(), None);
        form.api_key.replace_text(" k3y ");
        let sub = form.submission();
        assert_eq!(
            sub,
            Some(LoginSubmission {
                realm_url: "https://chat.zune.test/".to_owned(),
                email: "owner@zune.test".to_owned(),
                api_key: "k3y".to_owned(),
            })
        );
    }

    /// The size that the placeholder of the only image on `view` is drawn with.
    fn placeholder_size(view: &PiluzViewState) -> (f32, f32) {
        let mut rt = crate::tests::runtime(view.clone());
        crate::tests::frames(&mut rt, 2);
        let elements = rt.elements();
        let image = elements
            .iter()
            .find(|e| e.role == "link" && e.path.ends_with("/body/b0"));
        match image {
            Some(e) => (e.rect[2], e.rect[3]),
            None => panic!("no image"),
        }
    }

    #[test]
    fn an_image_keeps_its_size_after_its_pixels_are_dropped() {
        let mut view = view_with_images(1);
        assert_eq!(placeholder_size(&view), (320.0, 180.0));
        let pixels = || Pixels::from_rgba(300, 320, vec![0; 300 * 320 * 4]);
        view.insert_media("u1".to_owned(), pixels(), 0);

        // For the cap.
        let chrome = view.media_outside_messages();
        view.media.enforce_cap(&chrome, 0);
        assert!(view.media.is_empty());
        assert_eq!(placeholder_size(&view), (300.0, 320.0));

        // Because its message was not shown for a while.
        view.insert_media("u1".to_owned(), pixels(), 0);
        let shown = std::mem::take(&mut view.conversation.messages);
        view.prune_media();
        assert!(view.media.is_empty() && view.media.over_cap_len() == 0);
        view.conversation.messages = shown;
        assert_eq!(placeholder_size(&view), (300.0, 320.0));

        // What the server says about the size comes first.
        if let Block::Image { dimensions, .. } =
            &mut Arc::make_mut(&mut view.conversation.messages[0].body).blocks[0]
        {
            *dimensions = Some((200, 100));
        }
        assert_eq!(placeholder_size(&view), (200.0, 100.0));
    }

    #[test]
    fn a_size_read_from_a_file_redraws_the_messages_that_show_it() {
        let mut view = view_with_images(1);
        let version = view.messages_version;
        view.note_media_dimensions("elsewhere", (100, 50));
        view.note_media_dimensions("u1", (0, 50));
        assert_eq!(view.messages_version, version);
        assert_eq!(view.media.dimensions("u1"), None);

        view.note_media_dimensions("u1", (6000, 4000));
        assert_eq!(view.messages_version, version + 1);
        assert_eq!(placeholder_size(&view), (480.0, 320.0));
        // The same again, and what it was decoded to.
        view.note_media_dimensions("u1", (6000, 4000));
        view.note_media_dimensions("u1", (1280, 853));
        assert_eq!(view.messages_version, version + 1);
        view.note_media_dimensions("u1", (4000, 6000));
        assert_eq!(view.messages_version, version + 2);
    }

    #[test]
    fn a_size_from_a_file_redraws_nothing_where_the_server_gave_one() {
        let mut view = view_with_images(2);
        for row in &mut view.conversation.messages {
            if let Block::Image {
                src, dimensions, ..
            } = &mut Arc::make_mut(&mut row.body).blocks[0]
            {
                *src = "u".to_owned();
                *dimensions = Some((600, 400));
            }
        }
        let version = view.messages_version;
        view.note_media_dimensions("u", (6000, 4000));
        assert_eq!(view.messages_version, version);
        assert_eq!(view.media.dimensions("u"), Some((6000, 4000)));

        // One image without a size is enough, also inside other blocks.
        let row = &mut view.conversation.messages[1];
        let blocks = &mut Arc::make_mut(&mut row.body).blocks;
        if let Block::Image { dimensions, .. } = &mut blocks[0] {
            *dimensions = None;
        }
        *blocks = vec![Block::Quote(std::mem::take(blocks))];
        view.note_media_dimensions("u", (4000, 6000));
        assert_eq!(view.messages_version, version + 1);
    }

    #[test]
    fn image_sizes_are_bounded_and_belong_to_one_account() {
        let mut app = crate::demo_app_state();
        let mut view = PiluzViewState::from_app_state(&app);
        for i in 0..MEDIA_DIMENSIONS_CAP + 10 {
            view.note_media_dimensions(&format!("u{i}"), (1, 1));
            // Learned again, it stays as old as it was.
            view.note_media_dimensions("u0", (400, 1));
        }
        assert_eq!(view.media.dimensions_len(), MEDIA_DIMENSIONS_CAP);
        let last = format!("u{}", MEDIA_DIMENSIONS_CAP + 9);
        assert!(view.media.dimensions(&last).is_some());
        assert!(view.media.dimensions("u1").is_none());

        view.sync_from_app_state(&app);
        assert!(view.media.dimensions_len() > 0, "the same Account");
        let mut other = app.accounts[0].clone();
        other.id = AccountId("other".to_owned());
        app.active_account = Some(other.id.clone());
        app.accounts.push(other);
        view.sync_from_app_state(&app);
        assert_eq!(view.media.dimensions_len(), 0, "another Account");

        view.note_media_dimensions("u1", (1, 1));
        view.sync_from_app_state(&AppState::default());
        assert_eq!(view.media.dimensions_len(), 0, "signed out");
    }

    #[test]
    fn referenced_media_slots_classify_and_upgrade_duplicates() {
        let mut view = view_with_images(1);
        let shared = "https://chat.zune.test/shared.png".to_owned();
        let emoji = "https://chat.zune.test/emoji.png".to_owned();
        let thumb = "https://chat.zune.test/thumb.png".to_owned();
        let inline = "https://chat.zune.test/inline.png".to_owned();
        let block = "https://chat.zune.test/block.png".to_owned();
        let avatar = "https://chat.zune.test/avatar.png".to_owned();
        let blocks = vec![
            Block::Paragraph(vec![
                Inline::CustomEmoji {
                    name: "e".to_owned(),
                    src: emoji.clone(),
                },
                Inline::CustomEmoji {
                    name: "s".to_owned(),
                    src: shared.clone(),
                },
                Inline::InlineImage {
                    src: inline.clone(),
                    alt: String::new(),
                },
            ]),
            Block::LinkEmbed {
                href: "https://example.com".to_owned(),
                title: String::new(),
                description: String::new(),
                image_url: Some(thumb.clone()),
            },
            Block::Image {
                src: shared.clone(),
                href: None,
                alt: String::new(),
                dimensions: None,
                placeholder: false,
            },
            Block::Image {
                src: block.clone(),
                href: None,
                alt: String::new(),
                dimensions: None,
                placeholder: false,
            },
        ];
        view.conversation.messages[0].body = Arc::new(RenderDoc { blocks });
        view.active_view = Some(ActiveView::Inbox { selected: None });
        view.sidebar.direct_messages.push(DmRow {
            key: ConversationKey::direct_message([UserId(1), UserId(2)]),
            label: "Alice".to_owned(),
            unread: 0,
            active: false,
            initials: "A".to_owned(),
            avatar_url: Some(avatar.clone()),
            is_group: false,
            presence: None,
            preview_text: None,
            preview_snippet: None,
            last_timestamp: None,
            max_message_id: MessageId(0),
            last_sender_id: None,
            has_unsent: false,
            pinned: false,
            archived: false,
            muted: false,
        });
        view.refresh_dm_inbox();
        assert_eq!(
            view.referenced_media_slots(),
            vec![
                (avatar, MediaSlot::Avatar),
                (emoji, MediaSlot::Emoji),
                (shared, MediaSlot::BlockImage),
                (inline, MediaSlot::InlineImage),
                (thumb, MediaSlot::LinkThumb),
                (block, MediaSlot::BlockImage),
            ]
        );
    }
}
