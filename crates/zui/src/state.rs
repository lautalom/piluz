//! The UI projection of the model.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use rune::{Pixels, TextEdit};
use zmodel::{
    AccountId, AccountState, AppState, ChannelId, ConnectionState, ConversationKey, MessageId,
    UiAction, UserId, WidgetView,
};
use zrender::{Block, Inline, RenderDoc};

use crate::composer::{ComposerState, EditBoxState, EmojiPickerState, PendingUpload};

/// Topics listed per Channel in the sidebar, most recent first.
pub const SIDEBAR_TOPIC_CAP: usize = 50;

/// Gives the views access to the [`PiluzViewState`] inside whatever state type the window runs
/// on, so [`crate::view`] works with `AppSpec<PiluzViewState>` and with a larger app host alike.
pub trait HasViewState: 'static {
    fn view_state(&self) -> &PiluzViewState;
    fn view_state_mut(&mut self) -> &mut PiluzViewState;
}

impl HasViewState for PiluzViewState {
    fn view_state(&self) -> &PiluzViewState {
        self
    }

    fn view_state_mut(&mut self) -> &mut PiluzViewState {
        self
    }
}

/// One Organization tile in the left rail.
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
    pub topics: Vec<TopicRow>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DmRow {
    pub key: ConversationKey,
    pub label: String,
    pub unread: usize,
    pub active: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SidebarView {
    pub organization_name: String,
    pub channels: Vec<ChannelRow>,
    pub direct_messages: Vec<DmRow>,
}

/// One emoji under a message: how many users reacted with it and whether the current user
/// is one of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReactionPill {
    pub emoji_name: String,
    pub emoji_code: String,
    pub reaction_type: String,
    pub count: usize,
    pub reacted_by_me: bool,
}

/// One message in the Conversation pane. `Debug` omits the sender name, body, widget text,
/// and reaction emoji.
#[derive(Clone, PartialEq, Eq)]
pub struct MessageRow {
    pub id: MessageId,
    pub sender_id: UserId,
    /// Sent by the current user.
    pub is_mine: bool,
    pub sender: String,
    pub timestamp: i64,
    pub body: RenderDoc,
    pub widget: Option<WidgetView>,
    /// Seconds since the epoch of the last content edit; `None` if never edited.
    pub last_edit_timestamp: Option<i64>,
    /// In the model's `(reaction_type, emoji_code)` order.
    pub reactions: Vec<ReactionPill>,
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
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConversationView {
    pub key: Option<ConversationKey>,
    pub title: String,
    pub messages: Vec<MessageRow>,
    /// "Iago is typing…" and similar, or `None` when nobody else is typing here.
    pub typing_label: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatusView {
    pub connection: ConnectionState,
    pub has_accounts: bool,
    pub total_unread: usize,
}

impl StatusView {
    pub fn label(&self) -> String {
        if !self.has_accounts {
            return "Offline · no Organization added".to_owned();
        }
        match self.connection {
            ConnectionState::Offline => "Offline · showing saved messages".to_owned(),
            ConnectionState::Connecting => "Connecting…".to_owned(),
            ConnectionState::Connected => "Connected".to_owned(),
            ConnectionState::Backoff { retry_in_ms, .. } => {
                format!(
                    "Reconnecting in {} s · showing saved messages",
                    retry_in_ms.div_ceil(1000)
                )
            }
        }
    }
}

/// The server URL as `Debug` may print it. A URL with userinfo (`@`), a query (`?`), or a
/// fragment (`#`) can carry a pasted credential, so it prints as `[REDACTED]`.
fn debug_realm_url(url: &str) -> &str {
    if url.contains(['@', '?', '#']) {
        "[REDACTED]"
    } else {
        url
    }
}

/// What the login form hands to `app`. `Debug` prints only the server URL, and only when it
/// cannot hold a credential. Dropping it clears the email and API key strings.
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
            .field("realm_url", &debug_realm_url(&self.realm_url))
            .field("email", &"[REDACTED]")
            .field("api_key", &"[REDACTED]")
            .finish()
    }
}

/// The add-Organization form. `Debug` omits the email and API key, redacts a server URL that
/// could hold a credential, and prints only whether an error is shown.
#[derive(Clone, PartialEq)]
pub struct LoginFormState {
    pub open: bool,
    pub realm_url: TextEdit,
    pub email: TextEdit,
    /// A secure edit: masked on screen, no undo or copy, redacted by `TextEdit`'s `Debug`.
    pub api_key: TextEdit,
    pub submitting: bool,
    pub error: Option<String>,
}

impl Default for LoginFormState {
    fn default() -> Self {
        Self {
            open: false,
            realm_url: TextEdit::default(),
            email: TextEdit::default(),
            api_key: TextEdit::default().secure(),
            submitting: false,
            error: None,
        }
    }
}

impl fmt::Debug for LoginFormState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoginFormState")
            .field("open", &self.open)
            .field("realm_url", &debug_realm_url(&self.realm_url.text))
            .field("email", &"[REDACTED]")
            .field("api_key", &"[REDACTED]")
            .field("submitting", &self.submitting)
            .field("has_error", &self.error.is_some())
            .finish()
    }
}

impl LoginFormState {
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

/// Everything the views draw, derived from [`AppState`], plus UI-local state that survives
/// re-projection.
///
/// `Debug` omits message bodies, decoded media, login secrets, Draft and edit text, emoji
/// searches, and local file paths.
#[derive(Clone, Default)]
pub struct PiluzViewState {
    pub organizations: Vec<OrgRailItem>,
    pub sidebar: SidebarView,
    pub conversation: ConversationView,
    pub status: StatusView,
    /// Decoded images keyed by the URL string a [`RenderDoc`] carries. `app` fills it.
    pub media: BTreeMap<String, Pixels>,
    /// Spoilers the user opened, by message and spoiler position in that message.
    pub open_spoilers: BTreeSet<(MessageId, usize)>,
    /// Channels whose Topic list is collapsed in the sidebar.
    pub collapsed_channels: BTreeSet<ChannelId>,
    pub login: LoginFormState,
    /// Intents raised by handlers since `app` last drained them.
    pub pending_actions: Vec<UiAction>,
    /// A login the user submitted, waiting for `app` to run it.
    pub pending_login: Option<LoginSubmission>,
    /// Links the user clicked, waiting for `app` to open them.
    pub pending_open_urls: Vec<String>,
    /// Changes whenever the Conversation or its messages change; keys the virtual list.
    pub messages_version: u64,
    pub composer: ComposerState,
    /// The inline edit box for the message being edited.
    pub edit_box: EditBoxState,
    pub emoji_picker: Option<EmojiPickerState>,
    /// The message whose Delete button asked for confirmation.
    pub confirm_delete: Option<MessageId>,
    /// Files attached since `app` last called [`PiluzViewState::drain_uploads`].
    pub pending_uploads: Vec<PendingUpload>,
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
            .field("media", &self.media.len())
            .field("open_spoilers", &self.open_spoilers.len())
            .field("collapsed_channels", &self.collapsed_channels)
            .field("login", &self.login)
            .field("pending_actions", &self.pending_actions.len())
            .field("pending_login", &self.pending_login)
            .field("pending_open_urls", &self.pending_open_urls.len())
            .field("messages_version", &self.messages_version)
            .field("composer", &self.composer)
            .field("edit_box", &self.edit_box)
            .field("emoji_picker", &self.emoji_picker)
            .field("confirm_delete", &self.confirm_delete)
            .field("pending_uploads", &self.pending_uploads)
            .finish()
    }
}

fn initials(name: &str) -> String {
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

fn user_name(acct: &AccountState, id: UserId) -> &str {
    acct.users
        .get(&id)
        .map_or("Unknown user", |u| u.full_name.as_str())
}

/// The sidebar and title label of a Direct Message: the other participants, or the current
/// user marked "(you)" for a self-DM.
fn dm_label(acct: &AccountState, users: &[UserId]) -> String {
    let others: Vec<&str> = users
        .iter()
        .filter(|u| Some(**u) != acct.user_id)
        .map(|u| user_name(acct, *u))
        .collect();
    if !others.is_empty() {
        return others.join(", ");
    }
    match acct.user_id.and_then(|me| acct.users.get(&me)) {
        Some(me) => format!("{} (you)", me.full_name),
        None => "You".to_owned(),
    }
}

impl PiluzViewState {
    /// A fresh projection with the login form closed.
    pub fn from_app_state(app: &AppState) -> Self {
        let mut view = Self::default();
        view.sync_from_app_state(app);
        view
    }

    /// Opens the login form when no Organization exists, for first start.
    pub fn open_login_if_empty(&mut self) {
        if self.organizations.is_empty() {
            self.login.open = true;
        }
    }

    /// Re-projects `app` into the model-derived fields. UI-local state (media, spoilers,
    /// collapsed Channels, the login form, and pending intents) is kept. `messages_version`
    /// changes only when the Conversation or its messages do, or the edit box or a Delete
    /// confirmation changes how a row draws. Composer text follows the rules of
    /// [`PiluzViewState::sync_composer_from_app_state`].
    pub fn sync_from_app_state(&mut self, app: &AppState) {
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
        self.status = StatusView {
            connection: app.active().map(|a| a.connection).unwrap_or_default(),
            has_accounts: !app.accounts.is_empty(),
            total_unread: app.total_unread(),
        };

        let (sidebar, conversation) = match app.active() {
            Some(acct) => (self.project_sidebar(acct), project_conversation(acct)),
            None => (SidebarView::default(), ConversationView::default()),
        };
        self.sidebar = sidebar;
        if conversation.key != self.conversation.key
            || conversation.messages != self.conversation.messages
        {
            self.messages_version = self.messages_version.wrapping_add(1);
        }
        if conversation.key != self.conversation.key {
            self.emoji_picker = None;
            self.confirm_delete = None;
        }
        self.conversation = conversation;
        self.sync_composer_inner(app, true);
    }

    fn project_sidebar(&self, acct: &AccountState) -> SidebarView {
        let active = acct.active_conversation.as_ref();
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
                expanded: !self.collapsed_channels.contains(&c.id),
                topics: acct
                    .topics
                    .get(&c.id)
                    .into_iter()
                    .flatten()
                    .take(SIDEBAR_TOPIC_CAP)
                    .map(|t| TopicRow {
                        name: t.name.clone(),
                        unread: acct.unread.topic_unread_count(c.id, &t.name),
                        muted: acct.unread.is_topic_muted(c.id, &t.name),
                        active: matches!(
                            active,
                            Some(ConversationKey::ChannelTopic { channel_id, topic })
                                if *channel_id == c.id && *topic == t.name
                        ),
                    })
                    .collect(),
            })
            .collect();
        let direct_messages = acct
            .dm_conversations
            .iter()
            .filter_map(|dm| {
                let ConversationKey::DirectMessage(users) = &dm.key else {
                    return None;
                };
                Some(DmRow {
                    key: dm.key.clone(),
                    label: dm_label(acct, users),
                    unread: acct.unread.dm_unread_count(users),
                    active: active == Some(&dm.key),
                })
            })
            .collect();
        SidebarView {
            organization_name: acct.realm_name.clone(),
            channels,
            direct_messages,
        }
    }

    /// Stores decoded pixels for `url` and bumps `messages_version`, so message rows that are
    /// already mounted rebuild and swap their placeholder for the image.
    pub fn insert_media(&mut self, url: String, pixels: Pixels) {
        self.media.insert(url, pixels);
        self.messages_version = self.messages_version.wrapping_add(1);
    }

    /// Every image URL the open Conversation's messages reference, each once, in message
    /// order: block images, link preview thumbnails, custom emoji, and inline images.
    pub fn referenced_media_urls(&self) -> Vec<String> {
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        let mut add = |url: &str| {
            if !url.is_empty() && seen.insert(url.to_owned()) {
                out.push(url.to_owned());
            }
        };
        for m in &self.conversation.messages {
            collect_block_media(&m.body.blocks, &mut add);
        }
        out
    }
}

fn project_conversation(acct: &AccountState) -> ConversationView {
    let title = match &acct.active_conversation {
        Some(ConversationKey::ChannelTopic { channel_id, topic }) => {
            let channel = acct
                .channels
                .get(channel_id)
                .map_or("unknown", |c| c.name.as_str());
            format!("#{channel} › {topic}")
        }
        Some(ConversationKey::DirectMessage(users)) => dm_label(acct, users),
        None => String::new(),
    };
    let typing_label = acct
        .active_conversation
        .as_ref()
        .and_then(|conv| typing_label(acct, conv));
    ConversationView {
        key: acct.active_conversation.clone(),
        title,
        messages: acct
            .messages
            .iter()
            .map(|m| MessageRow {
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
                        count: r.user_ids.len(),
                        reacted_by_me: acct.user_id.is_some_and(|me| r.user_ids.contains(&me)),
                    })
                    .collect(),
            })
            .collect(),
        typing_label,
    }
}

/// Who is typing in `conv`, by name: one, two, or the first two and a count of the rest.
fn typing_label(acct: &AccountState, conv: &ConversationKey) -> Option<String> {
    let typers = acct.active_typers(conv);
    let names: Vec<&str> = typers.iter().map(|u| user_name(acct, *u)).collect();
    match names[..] {
        [] => None,
        [one] => Some(format!("{one} is typing…")),
        [a, b] => Some(format!("{a} and {b} are typing…")),
        [a, b, _] => Some(format!("{a}, {b}, and 1 other are typing…")),
        [a, b, ref rest @ ..] => Some(format!("{a}, {b}, and {} others are typing…", rest.len())),
    }
}

fn collect_block_media(blocks: &[Block], add: &mut impl FnMut(&str)) {
    for block in blocks {
        match block {
            Block::Paragraph(inlines) | Block::Heading { inlines, .. } => {
                collect_inline_media(inlines, add);
            }
            Block::Quote(inner) => collect_block_media(inner, add),
            Block::List { items, .. } => {
                for item in items {
                    collect_block_media(item, add);
                }
            }
            Block::Table { headers, rows } => {
                for cell in headers.iter().chain(rows.iter().flatten()) {
                    collect_inline_media(cell, add);
                }
            }
            Block::Spoiler { header, content } => {
                collect_inline_media(header, add);
                collect_block_media(content, add);
            }
            Block::Image { src, .. } => add(src),
            Block::LinkEmbed {
                image_url: Some(url),
                ..
            } => add(url),
            Block::CodeBlock { .. }
            | Block::Video { .. }
            | Block::Audio { .. }
            | Block::LinkEmbed { .. }
            | Block::MathDisplay { .. }
            | Block::Rule => {}
        }
    }
}

fn collect_inline_media(inlines: &[Inline], add: &mut impl FnMut(&str)) {
    for inline in inlines {
        match inline {
            Inline::Bold(c) | Inline::Italic(c) | Inline::Strike(c) => {
                collect_inline_media(c, add);
            }
            Inline::Link { content, .. } => collect_inline_media(content, add),
            Inline::CustomEmoji { src, .. } | Inline::InlineImage { src, .. } => add(src),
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
        assert_eq!(view.status.label(), "Offline · no Organization added");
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
            },
        );
        let app = AppState {
            accounts: vec![acct],
            active_account: Some(id),
            now_ms: 0,
        };
        let view = PiluzViewState::from_app_state(&app);
        assert_eq!(view.organizations[0].initials, "PT");
        assert!(view.organizations[0].active);
        assert_eq!(view.sidebar.channels[0].name, "general");
        assert!(view.sidebar.channels[0].expanded);
        assert_eq!(view.status.label(), "Offline · showing saved messages");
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
}
