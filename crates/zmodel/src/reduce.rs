//! Inputs, effects, and the reducer.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::PathBuf;

use serde::Deserialize as _;
use zapi::{
    Anchor, FlagMessageDetail, FlagOp, FlagsForNarrowRequest, GetMessagesQuery, MessageDestination,
    MessageDto, NarrowTerm, RawEvent, ReactionDto, ReactionRequest, RealmEmojiDto, RealmUserEvent,
    RegisterResponse, SendMessageRequest, StreamChange, StreamEvent, SubmessageDto,
    SubscriptionDto, TypingOp, TypingRequest, TypingUserDto, UpdateMessageRequest, ZulipEvent,
    ZulipEventEnvelope,
};

use crate::all_orgs::{self, AllOrgSearch};
use crate::outbox::Now;
use crate::pages::{HistoryPage, LiveChange, arrivals, replay};
use crate::rpc::{AccountRequest, AccountResponse, ConversationIds, RedactedResult};
use crate::state::{conversation_of, custom_realm_icon, normalize_flags, server_now_secs};
use crate::topic_starts;
use crate::{
    AccountId, AccountState, ActiveView, AppState, AvatarError, AvatarUpdateState, ChannelId,
    ChannelSummary, ConnectionState, ConversationKey, CrossOrgHit, CustomEmoji, DeleteError,
    DeleteFailure, DmInboxFlags, DmPreview, DraftKey, DraftText, EditMessageState, LinkedMessage,
    MessageId, MessageView, OutboxEntry, OutgoingTypingState, OwnUpdateError, OwnUpdateState,
    RedactedDraftKey, ServerSearch, TopicSummary, TypingEntry, UploadState, UserId, UserPresence,
    UserStatus, UserSummary, VisibilityPolicy, WidgetView, WriteError, dm_preview_snippet, outbox,
    parse_search_query,
};

/// Messages requested per history page: when a Conversation opens, when scrolling back, and
/// from the cache on cold start.
pub const HISTORY_PAGE: u32 = 50;

/// Messages requested per older Combined Feed page so busy Topics are crossed quickly.
const COMBINED_FEED_OLDER_PAGE: u32 = 200;

/// Messages requested to fill the previews of the Direct Message list.
const RECENT_DMS_PAGE: u32 = 100;

/// User intents raised by the UI. `zui` re-exports this type.
///
/// `Debug` omits Draft text, search queries, and poll option and todo task text.
#[derive(Clone, PartialEq, Eq)]
pub enum UiAction {
    SelectAccount(AccountId),
    /// Forget an Account. The model drops its state; `app` deletes what is stored for it.
    RemoveAccount(AccountId),
    OpenConversation(ConversationKey),
    /// Open what a link to a message names. With `at_message`, unless the message is already
    /// loaded, the page that ends with it replaces the newest messages; without it the
    /// Conversation opens at its newest messages. A server that is asked then says where the
    /// message is now, and the view follows a Topic that was moved, renamed, or resolved.
    OpenMessage {
        conversation: ConversationKey,
        message_id: MessageId,
        at_message: bool,
    },
    /// Switch to `account` and open one of its Conversations. An unknown Account changes nothing.
    OpenCrossOrgConversation {
        account: AccountId,
        conversation: ConversationKey,
    },
    EditDraft {
        key: DraftKey,
        text: DraftText,
    },
    /// Moves the text of a Draft to the outbox, which sends it now or once the Account is online.
    SendDraft(DraftKey),
    /// Send the Draft whose send failed. The key is used only when no send has failed.
    RetrySend(DraftKey),
    /// Sends a failed message of the outbox again, or one that waits without further delay. Named
    /// by its [`OutboxEntry::local_id`].
    RetryOutboxEntry(String),
    /// Takes a message out of the outbox and puts its text back into the Draft of its
    /// Conversation. Ignored while the message is on its way.
    CancelOutboxEntry(String),
    MarkConversationRead(ConversationKey),
    /// Fetch the page of messages older than `before_id`.
    LoadOlderMessages {
        conversation: ConversationKey,
        before_id: MessageId,
    },
    /// Fetch an older page of the Combined Feed before its oldest loaded message.
    LoadOlderFeed,
    /// Return to the newest messages of the open Conversation after paging back detached it
    /// from them.
    JumpToLatest,
    /// Fetch again whatever failed: pages of the open Conversation, the active feed view, Topic
    /// lists, and the newest Direct Messages. Ignored unless connected, as the next change to
    /// [`ConnectionState::Connected`] does the same.
    RetryFailedFetches,
    SetTopicVisibility {
        channel_id: ChannelId,
        topic: String,
        policy: VisibilityPolicy,
    },
    /// Subscribe to a Channel by its current name. Ignored for an unknown or archived one.
    SubscribeChannel(ChannelId),
    /// Unsubscribe from a Channel. Ignored for an unknown or archived one.
    UnsubscribeChannel(ChannelId),
    /// Mute or unmute a Channel. Ignored unless the user is subscribed to it, as the server
    /// refuses it for any other.
    SetChannelMuted {
        channel_id: ChannelId,
        muted: bool,
    },
    /// Change a Channel's `#rrggbb` color. Ignored unless the user is subscribed to it and the
    /// color is a valid hex color that differs from the current one.
    SetChannelColor {
        channel_id: ChannelId,
        color: String,
    },
    /// The Topic name typed for the Channel's [`DraftKey::NewTopic`] Draft.
    SetNewTopicName {
        channel_id: ChannelId,
        topic: String,
    },
    /// Open the edit box for a message and fetch its Markdown source.
    BeginEditMessage(MessageId),
    UpdateEditContent(DraftText),
    SaveEditMessage,
    CancelEditMessage,
    DeleteMessage(MessageId),
    /// Add the user's reaction, or remove it if they already reacted with this emoji.
    ToggleReaction {
        message_id: MessageId,
        emoji_name: String,
        emoji_code: String,
        reaction_type: String,
    },
    DismissWriteError,
    /// Make the image file at `path` the profile picture of the user of `account`, active or not.
    /// Ignored while the Organization does not allow it or another change is under way.
    UploadAvatar {
        account: AccountId,
        path: PathBuf,
    },
    /// Remove the picture the user uploaded in the active Account. Ignored without one, and in the
    /// same cases as [`UiAction::UploadAvatar`].
    ResetAvatar,
    /// Show others when the user of the active Account is online, or appear offline to them. Ignored
    /// while another such change is under way, and where the Organization disabled presence.
    SetPresenceEnabled(bool),
    /// Replace the status of the user of the active Account. An empty one clears it. Whitespace
    /// around the text is dropped. Ignored when the text is over [`zapi::MAX_STATUS_TEXT_CHARS`] and
    /// while another change of the status is under way.
    SetStatus(UserStatus),
    /// Switch the main pane. Opening a Conversation this way is the same as
    /// [`UiAction::OpenConversation`].
    OpenView(ActiveView),
    /// The view shows these Topics of the Channel in [`ActiveView::Channel`] now, or is about to:
    /// fetch the first messages that are missing. Ignored unless connected.
    LoadTopicStarts {
        channel_id: ChannelId,
        topics: Vec<String>,
    },
    /// Search for `query`; an empty query opens the Combined Feed.
    Search(String),
    /// Search the cached messages of every Account for `query`. With one Account this is the same
    /// as [`UiAction::Search`].
    SearchAllOrganizations(String),
    /// Leave a search for the unread Conversations.
    ClearSearch,
    /// Star the message, or unstar it if starred.
    ToggleStar(MessageId),
    /// Mark the given messages read, for example as they scroll into view.
    MarkMessagesRead(Vec<MessageId>),
    MarkUnreadFrom(MessageId),
    CreateReminder {
        message_id: MessageId,
        deliver_at: i64,
    },
    DismissReminderNotice,
    /// Schedule the Draft at `key` for delivery at `deliver_at` (Unix seconds).
    ScheduleDraft {
        key: DraftKey,
        deliver_at: i64,
    },
    DismissScheduledNotice,
    /// Mark every message in the Channel read, muted Topics included.
    MarkChannelRead(ChannelId),
    /// Mark a Direct Message conversation unread from its latest known message.
    MarkConversationUnread(ConversationKey),
    /// Pin or unpin a Direct Message conversation locally in the Inbox.
    SetDmPinned {
        conversation: ConversationKey,
        pinned: bool,
    },
    /// Archive or unarchive a Direct Message conversation locally in the Inbox.
    SetDmArchived {
        conversation: ConversationKey,
        archived: bool,
    },
    /// Mute or unmute a Direct Message conversation locally (suppresses notifications).
    SetDmMuted {
        conversation: ConversationKey,
        muted: bool,
    },
    SetAutoMarkRead(bool),
    /// Vote for a poll option, or take the vote back if the user already voted for it.
    PollVote {
        message_id: MessageId,
        option_key: String,
    },
    PollAddOption {
        message_id: MessageId,
        option_text: String,
    },
    /// Toggle a todo task between done and not done.
    TodoToggleTask {
        message_id: MessageId,
        task_key: String,
    },
    TodoAddTask {
        message_id: MessageId,
        task: String,
        desc: String,
    },
}

macro_rules! dbg_fields {
    ($s:expr;) => {};
    ($s:expr; $field:ident => _ $(, $($rest:tt)*)?) => {
        dbg_fields!($s; $($($rest)*)?);
    };
    ($s:expr; $field:ident => $label:literal : $val:expr $(, $($rest:tt)*)?) => {
        $s.field($label, &$val);
        dbg_fields!($s; $($($rest)*)?);
    };
    ($s:expr; $field:ident => $val:expr $(, $($rest:tt)*)?) => {
        $s.field(stringify!($field), &$val);
        dbg_fields!($s; $($($rest)*)?);
    };
    ($s:expr; $field:ident $(, $($rest:tt)*)?) => {
        $s.field(stringify!($field), $field);
        dbg_fields!($s; $($($rest)*)?);
    };
}

macro_rules! dbg_struct_arm {
    ($f:expr, $name:ident, non_exhaustive, $($fields:tt)*) => {{
        let mut s = $f.debug_struct(stringify!($name));
        dbg_fields!(s; $($fields)*);
        s.finish_non_exhaustive()
    }};
    ($f:expr, $name:ident, exhaustive, $($fields:tt)*) => {{
        let mut s = $f.debug_struct(stringify!($name));
        dbg_fields!(s; $($fields)*);
        s.finish()
    }};
}

impl fmt::Debug for UiAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SelectAccount(id) => f.debug_tuple("SelectAccount").field(id).finish(),
            Self::RemoveAccount(id) => f.debug_tuple("RemoveAccount").field(id).finish(),
            Self::OpenConversation(c) => f.debug_tuple("OpenConversation").field(c).finish(),
            Self::OpenMessage {
                conversation,
                message_id,
                at_message,
            } => f
                .debug_struct("OpenMessage")
                .field("conversation", conversation)
                .field("message_id", message_id)
                .field("at_message", at_message)
                .finish(),
            Self::OpenCrossOrgConversation {
                account,
                conversation,
            } => dbg_struct_arm!(
                f,
                OpenCrossOrgConversation,
                exhaustive,
                account,
                conversation
            ),
            Self::EditDraft { key, text } => dbg_struct_arm!(f, EditDraft, exhaustive, key, text),
            Self::SendDraft(k) => f.debug_tuple("SendDraft").field(k).finish(),
            Self::RetrySend(k) => f.debug_tuple("RetrySend").field(k).finish(),
            Self::RetryOutboxEntry(id) => f.debug_tuple("RetryOutboxEntry").field(id).finish(),
            Self::CancelOutboxEntry(id) => f.debug_tuple("CancelOutboxEntry").field(id).finish(),
            Self::MarkConversationRead(c) => {
                f.debug_tuple("MarkConversationRead").field(c).finish()
            }
            Self::LoadOlderMessages {
                conversation,
                before_id,
            } => dbg_struct_arm!(f, LoadOlderMessages, exhaustive, conversation, before_id),
            Self::LoadOlderFeed => f.write_str("LoadOlderFeed"),
            Self::JumpToLatest => f.write_str("JumpToLatest"),
            Self::RetryFailedFetches => f.write_str("RetryFailedFetches"),
            Self::SetTopicVisibility {
                channel_id,
                topic,
                policy,
            } => dbg_struct_arm!(f, SetTopicVisibility, exhaustive, channel_id, topic, policy),
            Self::SubscribeChannel(id) => f.debug_tuple("SubscribeChannel").field(id).finish(),
            Self::UnsubscribeChannel(id) => f.debug_tuple("UnsubscribeChannel").field(id).finish(),
            Self::SetChannelMuted { channel_id, muted } => {
                dbg_struct_arm!(f, SetChannelMuted, exhaustive, channel_id, muted)
            }
            Self::SetChannelColor { channel_id, color } => {
                dbg_struct_arm!(f, SetChannelColor, exhaustive, channel_id, color)
            }
            Self::SetNewTopicName { channel_id, topic } => {
                dbg_struct_arm!(f, SetNewTopicName, exhaustive, channel_id, topic)
            }
            Self::BeginEditMessage(id) => f.debug_tuple("BeginEditMessage").field(id).finish(),
            Self::UpdateEditContent(t) => f.debug_tuple("UpdateEditContent").field(t).finish(),
            Self::SaveEditMessage => f.write_str("SaveEditMessage"),
            Self::CancelEditMessage => f.write_str("CancelEditMessage"),
            Self::DeleteMessage(id) => f.debug_tuple("DeleteMessage").field(id).finish(),
            Self::ToggleReaction {
                message_id,
                emoji_name,
                emoji_code,
                reaction_type,
            } => dbg_struct_arm!(
                f,
                ToggleReaction,
                exhaustive,
                message_id,
                emoji_name,
                emoji_code,
                reaction_type
            ),
            Self::DismissWriteError => f.write_str("DismissWriteError"),
            Self::UploadAvatar { account, path } => {
                dbg_struct_arm!(f, UploadAvatar, exhaustive, account, path => "path_len": path.as_os_str().len())
            }
            Self::ResetAvatar => f.write_str("ResetAvatar"),
            Self::SetPresenceEnabled(on) => f.debug_tuple("SetPresenceEnabled").field(on).finish(),
            Self::SetStatus(status) => f.debug_tuple("SetStatus").field(status).finish(),
            Self::OpenView(v) => f.debug_tuple("OpenView").field(v).finish(),
            Self::LoadTopicStarts { channel_id, topics } => {
                dbg_struct_arm!(f, LoadTopicStarts, exhaustive, channel_id, topics => "topics": topics.len())
            }
            Self::Search(query) => {
                dbg_struct_arm!(f, Search, exhaustive, query => "query_len": query.len())
            }
            Self::SearchAllOrganizations(query) => {
                dbg_struct_arm!(f, SearchAllOrganizations, exhaustive, query => "query_len": query.len())
            }
            Self::ClearSearch => f.write_str("ClearSearch"),
            Self::ToggleStar(id) => f.debug_tuple("ToggleStar").field(id).finish(),
            Self::MarkMessagesRead(ids) => f.debug_tuple("MarkMessagesRead").field(ids).finish(),
            Self::MarkUnreadFrom(id) => f.debug_tuple("MarkUnreadFrom").field(id).finish(),
            Self::CreateReminder {
                message_id,
                deliver_at,
            } => dbg_struct_arm!(f, CreateReminder, exhaustive, message_id, deliver_at),
            Self::DismissReminderNotice => f.write_str("DismissReminderNotice"),
            Self::ScheduleDraft { key, deliver_at } => f
                .debug_struct("ScheduleDraft")
                .field("key", &RedactedDraftKey(key))
                .field("deliver_at", deliver_at)
                .finish(),
            Self::DismissScheduledNotice => f.write_str("DismissScheduledNotice"),
            Self::MarkChannelRead(id) => f.debug_tuple("MarkChannelRead").field(id).finish(),
            Self::MarkConversationUnread(_) => f.write_str("MarkConversationUnread(..)"),
            Self::SetDmPinned { pinned, .. } => f
                .debug_struct("SetDmPinned")
                .field("pinned", pinned)
                .finish(),
            Self::SetDmArchived { archived, .. } => f
                .debug_struct("SetDmArchived")
                .field("archived", archived)
                .finish(),
            Self::SetDmMuted { muted, .. } => {
                f.debug_struct("SetDmMuted").field("muted", muted).finish()
            }
            Self::SetAutoMarkRead(on) => f.debug_tuple("SetAutoMarkRead").field(on).finish(),
            Self::PollVote {
                message_id,
                option_key,
            } => {
                dbg_struct_arm!(f, PollVote, exhaustive, message_id, option_key => "option_key_len": option_key.len())
            }
            Self::PollAddOption {
                message_id,
                option_text,
            } => {
                dbg_struct_arm!(f, PollAddOption, exhaustive, message_id, option_text => "option_text_len": option_text.len())
            }
            Self::TodoToggleTask {
                message_id,
                task_key,
            } => {
                dbg_struct_arm!(f, TodoToggleTask, exhaustive, message_id, task_key => "task_key_len": task_key.len())
            }
            Self::TodoAddTask {
                message_id,
                task,
                desc,
            } => {
                dbg_struct_arm!(f, TodoAddTask, exhaustive, message_id, task => "task_len": task.len(), desc => "desc_len": desc.len())
            }
        }
    }
}

/// One Account signed in (first login or re-auth), with its initial `/register` snapshot and any
/// persisted Drafts, outbox entries, and auto-mark-read setting from local storage.
///
/// `Debug` omits realm URLs, icon URLs, draft contents, and outbox bodies.
#[derive(Clone, PartialEq)]
pub struct AccountSignedIn {
    pub account: AccountId,
    pub realm_url: String,
    pub realm_icon_url: Option<String>,
    pub register: Box<RegisterResponse>,
    /// Whether to switch [`AppState::active_account`] to this Account. False when the Account has
    /// its own secondary window and the main window should stay on its current Organization.
    pub select_account: bool,
    pub auto_mark_read: Option<bool>,
    pub drafts: Vec<(DraftKey, DraftText)>,
    pub saved_outbox: Vec<OutboxEntry>,
}

impl fmt::Debug for AccountSignedIn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccountSignedIn")
            .field("account", &self.account)
            .field("has_realm_icon", &self.realm_icon_url.is_some())
            .field("register", &self.register)
            .field("select_account", &self.select_account)
            .field("auto_mark_read", &self.auto_mark_read)
            .field("drafts_len", &self.drafts.len())
            .field("saved_outbox_len", &self.saved_outbox.len())
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct QueueReset {
    pub account: AccountId,
    pub register: Box<RegisterResponse>,
    /// The old queue still worked and was read to its end before this one replaced it, so no
    /// event is missing. The open feed and the open Conversation's messages are kept, and only
    /// pages that were on their way or had failed are fetched again. False after an expiry.
    pub planned_replacement: bool,
}

/// Messages of one Conversation read from the local cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedMessagesLoaded {
    pub account: AccountId,
    pub conversation: ConversationKey,
    pub messages: Vec<MessageView>,
    /// `messages` starts at the first message of the Conversation, so the server has nothing older.
    pub found_oldest: bool,
}

/// The event-queue supervisor's connection state changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionChanged {
    pub account: AccountId,
    pub state: ConnectionState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftLoaded {
    pub account: AccountId,
    pub key: DraftKey,
    pub text: DraftText,
}

/// Everything that can change the model.
///
/// `Server` is much larger than the other variants. The contract in docs/contracts.md fixes
/// its shape, and inputs are consumed one at a time, so the size is accepted.
///
/// `Debug` omits raw message content, uploaded filenames, upload URLs, and search queries.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, PartialEq)]
pub enum ModelInput {
    Server(AccountId, ZulipEventEnvelope),
    /// The answer to one [`Effect::Request`] (or `UploadAvatar`).
    Response {
        account: AccountId,
        response: AccountResponse,
    },
    /// A new event queue was registered, replacing all queue-derived state.
    QueueReset(QueueReset),
    /// An Account completed sign-in or re-authentication.
    AccountSignedIn(AccountSignedIn),
    CachedMessagesLoaded(CachedMessagesLoaded),
    ConnectionChanged(ConnectionChanged),
    Ui(UiAction),
    DraftLoaded(DraftLoaded),
    DraftReceived(DraftLoaded),
    MessageReceived {
        account: AccountId,
        conversation: ConversationKey,
        text: DraftText,
    },
    /// The saved outbox of an Account, read when its state is set up.
    OutboxLoaded {
        account: AccountId,
        entries: Vec<OutboxEntry>,
    },
    /// `now_ms` counts on the app's own clock, which never goes back. `unix_secs` is the computer's
    /// time of day.
    Tick {
        now_ms: u64,
        unix_secs: i64,
    },
    UploadStarted {
        account: AccountId,
        key: DraftKey,
    },
    /// A file attached to the Draft `key` finished uploading; `Ok` holds the upload URL.
    FileUploaded {
        account: AccountId,
        key: DraftKey,
        filename: String,
        result: Result<String, String>,
    },
    /// The profile picture changed, or could not be: used when a local file read fails before
    /// reaching the server.
    AvatarUpdated {
        account: AccountId,
        result: Result<Option<String>, AvatarError>,
    },
    /// Who was seen when, from a presence report. It is added to what is known. `server_timestamp`
    /// is the server's clock in seconds since the epoch, as the server sent it; one that cannot be
    /// right is ignored.
    PresenceUpdated {
        account: AccountId,
        presences: BTreeMap<UserId, UserPresence>,
        server_timestamp: Option<f64>,
    },
    /// Offline search results from the local cache. Ignored unless a search for `query` is
    /// still the active view.
    LocalSearchLoaded {
        account: AccountId,
        query: String,
        messages: Vec<MessageView>,
    },
    /// The results of an [`Effect::SearchAllOrganizations`] with the same `search` and `reread`,
    /// and the Accounts whose cache could not be read. Ignored unless `search` is still the one in
    /// the view of its Account.
    AllOrganizationsSearchLoaded {
        search: AllOrgSearch,
        reread: Vec<(AccountId, MessageId)>,
        hits: Vec<CrossOrgHit>,
        skipped_accounts: Vec<AccountId>,
    },
    /// The persisted auto-mark-read setting.
    AutoMarkReadLoaded {
        account: AccountId,
        enabled: bool,
    },
    /// The persisted local-only DM Inbox flags (pinned, archived, muted).
    DmInboxFlagsLoaded {
        account: AccountId,
        flags: DmInboxFlags,
    },
}

impl fmt::Debug for ModelInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Server(a, e) => f.debug_tuple("Server").field(a).field(e).finish(),
            Self::Response { account, response } => {
                dbg_struct_arm!(f, Response, exhaustive, account, response)
            }
            Self::QueueReset(q) => f.debug_tuple("QueueReset").field(q).finish(),
            Self::AccountSignedIn(s) => f.debug_tuple("AccountSignedIn").field(s).finish(),
            Self::CachedMessagesLoaded(c) => {
                f.debug_tuple("CachedMessagesLoaded").field(c).finish()
            }
            Self::ConnectionChanged(c) => f.debug_tuple("ConnectionChanged").field(c).finish(),
            Self::Ui(a) => f.debug_tuple("Ui").field(a).finish(),
            Self::DraftLoaded(d) => f.debug_tuple("DraftLoaded").field(d).finish(),
            Self::DraftReceived(d) => f.debug_tuple("DraftReceived").field(d).finish(),
            Self::MessageReceived { account, text, .. } => f
                .debug_struct("MessageReceived")
                .field("account", account)
                .field("text", text)
                .finish_non_exhaustive(),
            Self::OutboxLoaded { account, entries } => {
                dbg_struct_arm!(f, OutboxLoaded, exhaustive, account, entries)
            }
            Self::Tick { now_ms, unix_secs } => {
                dbg_struct_arm!(f, Tick, exhaustive, now_ms, unix_secs)
            }
            Self::UploadStarted { account, key } => {
                dbg_struct_arm!(f, UploadStarted, exhaustive, account, key)
            }
            Self::FileUploaded {
                account,
                key,
                filename,
                result,
            } => {
                dbg_struct_arm!(f, FileUploaded, exhaustive, account, key, filename => "filename_len": filename.len(), result => RedactedResult(result, "url_len"))
            }
            Self::AvatarUpdated { account, result } => {
                dbg_struct_arm!(f, AvatarUpdated, exhaustive, account, result => "has_avatar": result.as_ref().map(Option::is_some))
            }
            Self::PresenceUpdated {
                account,
                presences,
                server_timestamp,
            } => {
                dbg_struct_arm!(f, PresenceUpdated, exhaustive, account, presences => "presences_len": presences.len(), server_timestamp)
            }
            Self::LocalSearchLoaded {
                account,
                query,
                messages,
            } => {
                dbg_struct_arm!(f, LocalSearchLoaded, exhaustive, account, query => "query_len": query.len(), messages => "messages_len": messages.len())
            }
            Self::AllOrganizationsSearchLoaded {
                search,
                reread,
                hits,
                skipped_accounts,
            } => {
                dbg_struct_arm!(f, AllOrganizationsSearchLoaded, exhaustive, search, reread => "reread_len": reread.len(), hits => "hits_len": hits.len(), skipped_accounts => "skipped_accounts_len": skipped_accounts.len())
            }
            Self::AutoMarkReadLoaded { account, enabled } => {
                dbg_struct_arm!(f, AutoMarkReadLoaded, exhaustive, account, enabled)
            }
            Self::DmInboxFlagsLoaded { account, flags } => {
                dbg_struct_arm!(f, DmInboxFlagsLoaded, exhaustive, account, flags)
            }
        }
    }
}

/// A message's new content for the local cache. `Debug` prints lengths only.
///
/// When `rendering_only` is true the server re-rendered the message without a user edit, and
/// the cache must keep its stored edit timestamp even if `last_edit_timestamp` is `None`
/// (the model only knows the timestamp of messages in the open window).
#[derive(Clone, PartialEq, Eq)]
pub struct LocalMessageUpdate {
    pub message_id: MessageId,
    pub content_html: String,
    pub plain_text: String,
    pub last_edit_timestamp: Option<i64>,
    pub rendering_only: bool,
}

impl fmt::Debug for LocalMessageUpdate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalMessageUpdate")
            .field("message_id", &self.message_id)
            .field("content_html_len", &self.content_html.len())
            .field("plain_text_len", &self.plain_text.len())
            .field("last_edit_timestamp", &self.last_edit_timestamp)
            .field("rendering_only", &self.rendering_only)
            .finish()
    }
}

/// One changed row (or bulk snapshot trigger) of the cached sidebar. Each incremental variant
/// matches the `zstore` method of the same name. `Debug` prints IDs and counts only.
#[derive(Clone, PartialEq, Eq)]
pub enum SidebarChange {
    UpsertUser(UserSummary),
    RemoveUser(UserId),
    UpsertChannel(ChannelSummary),
    /// Removes the Channel and its Topic list.
    RemoveChannel(ChannelId),
    UpsertTopicMeta(ChannelId, TopicSummary),
    ReplaceChannelTopics(ChannelId, Vec<TopicSummary>),
    UpsertDm {
        user_ids: Vec<UserId>,
        max_message_id: MessageId,
    },
    SetTopicPolicy {
        channel_id: ChannelId,
        topic: String,
        policy: VisibilityPolicy,
    },
    UpsertCustomEmoji(CustomEmoji),
    /// Requests a coalesced full sidebar snapshot when a bulk mutation affects multiple tables.
    RequestSnapshot,
}

impl fmt::Debug for SidebarChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UpsertUser(user) => f.debug_tuple("UpsertUser").field(&user.id).finish(),
            Self::RemoveUser(id) => f.debug_tuple("RemoveUser").field(id).finish(),
            Self::UpsertChannel(ch) => f.debug_tuple("UpsertChannel").field(&ch.id).finish(),
            Self::RemoveChannel(id) => f.debug_tuple("RemoveChannel").field(id).finish(),
            Self::UpsertTopicMeta(channel, topic) => f
                .debug_tuple("UpsertTopicMeta")
                .field(channel)
                .field(&topic.max_message_id)
                .finish(),
            Self::ReplaceChannelTopics(channel, topics) => f
                .debug_tuple("ReplaceChannelTopics")
                .field(channel)
                .field(&topics.len())
                .finish(),
            Self::UpsertDm {
                user_ids,
                max_message_id,
            } => f
                .debug_struct("UpsertDm")
                .field("users", &user_ids.len())
                .field("max_message_id", max_message_id)
                .finish(),
            Self::SetTopicPolicy {
                channel_id,
                topic,
                policy,
            } => f
                .debug_struct("SetTopicPolicy")
                .field("channel_id", channel_id)
                .field("topic_len", &topic.len())
                .field("policy", policy)
                .finish(),
            Self::UpsertCustomEmoji(emoji) => {
                f.debug_tuple("UpsertCustomEmoji").field(&emoji.id).finish()
            }
            Self::RequestSnapshot => f.write_str("RequestSnapshot"),
        }
    }
}

/// Commands for `app` to carry out. The model never performs IO itself.
///
/// Variants ending in `Local` mirror a server event into the local cache; they never call
/// the server. Per-Account server RPCs go through [`Effect::Request`].
///
/// `Debug` prints lengths and counts instead of search narrows, FTS queries, media URLs, and
/// submessage content.
#[derive(Clone, PartialEq)]
pub enum Effect {
    /// One network RPC to `account`'s Zulip server. The answer returns as
    /// [`ModelInput::Response`].
    Request {
        account: AccountId,
        request: AccountRequest,
    },
    OpenedConversation {
        account: AccountId,
        conversation: ConversationKey,
    },
    /// Adds an entry to the saved outbox or replaces it. It has to be on disk before the next
    /// effect runs, which may send the message.
    SaveOutboxEntry {
        account: AccountId,
        entry: OutboxEntry,
    },
    DeleteOutboxEntry {
        account: AccountId,
        local_id: String,
    },
    PersistDraft {
        account: AccountId,
        key: DraftKey,
        text: DraftText,
    },
    ClearDraft {
        account: AccountId,
        key: DraftKey,
    },
    PersistMessages {
        account: AccountId,
        messages: Vec<MessageDto>,
        views: Vec<MessageView>,
    },
    /// Update one row of the cached sidebar, or request a coalesced full snapshot.
    PersistSidebarChange {
        account: AccountId,
        change: SidebarChange,
    },
    FetchMedia {
        account: AccountId,
        url: String,
    },
    /// Notify about a new message. `app` decides what text to show.
    Notify {
        account: AccountId,
        conversation: ConversationKey,
        message_id: MessageId,
    },
    SetTrayBadge {
        count: u32,
    },
    DeleteMessagesLocal {
        account: AccountId,
        message_ids: Vec<MessageId>,
    },
    UpdateMessageLocal {
        account: AccountId,
        update: LocalMessageUpdate,
    },
    /// The messages now belong to `conversation`.
    MoveMessagesLocal {
        account: AccountId,
        message_ids: Vec<MessageId>,
        conversation: ConversationKey,
    },
    /// With `all`, the flag applies to every cached message and `message_ids` is empty.
    UpdateMessageFlagsLocal {
        account: AccountId,
        message_ids: Vec<MessageId>,
        all: bool,
        op: FlagOp,
        flag: String,
    },
    UpdateReactionLocal {
        account: AccountId,
        message_id: MessageId,
        add: bool,
        user_id: UserId,
        emoji_name: String,
        emoji_code: String,
        reaction_type: String,
    },
    AppendSubmessageLocal {
        account: AccountId,
        submessage: SubmessageDto,
    },
    /// The newest history page of `conversation` after a resync. The cache should store
    /// `messages` and drop cached messages of `conversation` in the range they cover that
    /// are neither among them nor in `keep_live_ids` (messages that arrived live while the
    /// page was in flight).
    ReconcileCachedMessages {
        account: AccountId,
        conversation: ConversationKey,
        messages: Vec<MessageDto>,
        views: Vec<MessageView>,
        found_oldest: bool,
        found_newest: bool,
        keep_live_ids: Vec<MessageId>,
    },
    /// A page of older history arrived. The cache should drop its messages of `conversation`
    /// with an ID in `[min_id, before_id)` that are in neither `kept_ids` (the page) nor
    /// `live_ids` (messages that came into the Conversation while the page was in flight).
    /// `min_id` is `None` when the page reached the oldest message. The page itself is stored
    /// by the [`Effect::PersistMessages`] that follows.
    ReconcileConversationRange {
        account: AccountId,
        conversation: ConversationKey,
        kept_ids: Vec<MessageId>,
        min_id: Option<MessageId>,
        before_id: MessageId,
        found_oldest: bool,
        live_ids: Vec<MessageId>,
    },
    /// Remember which message is the first of `conversation`, or with `None` that it is not known,
    /// for [`CachedMessagesLoaded::found_oldest`]. Comes after the effects that store the page
    /// that said so.
    SetConversationFoundOldest {
        account: AccountId,
        conversation: ConversationKey,
        oldest_message_id: Option<MessageId>,
    },
    /// Read the image file at `path` and upload it as the user's profile picture; the result comes
    /// back as [`ModelInput::Response`] (`AccountResponse::AvatarUpdated`) or
    /// [`ModelInput::AvatarUpdated`] on local read error.
    UploadAvatar {
        account: AccountId,
        path: PathBuf,
    },
    /// Search the local cache for `query`; the result comes back as
    /// [`ModelInput::LocalSearchLoaded`] with the same `query`.
    SearchLocal {
        account: AccountId,
        query: String,
    },
    /// Search the local cache of every Account for the query of `search`, parsed for each of them;
    /// the newest [`ALL_ORGS_SEARCH_LIMIT`](crate::ALL_ORGS_SEARCH_LIMIT) matches come back as
    /// [`ModelInput::AllOrganizationsSearchLoaded`]. The cached messages in `reread` are results
    /// whether the caches find them or not.
    SearchAllOrganizations {
        search: AllOrgSearch,
        reread: Vec<(AccountId, MessageId)>,
    },
    PersistAutoMarkRead {
        account: AccountId,
        enabled: bool,
    },
    PersistDmInboxFlags {
        account: AccountId,
        flags: DmInboxFlags,
    },
}

impl fmt::Debug for Effect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Request { account, request } => {
                dbg_struct_arm!(f, Request, exhaustive, account, request)
            }
            Self::OpenedConversation {
                account,
                conversation,
            } => {
                dbg_struct_arm!(f, OpenedConversation, exhaustive, account, conversation => ConversationIds(conversation))
            }
            Self::SaveOutboxEntry { account, entry } => {
                dbg_struct_arm!(f, SaveOutboxEntry, exhaustive, account, entry)
            }
            Self::DeleteOutboxEntry { account, local_id } => {
                dbg_struct_arm!(f, DeleteOutboxEntry, exhaustive, account, local_id)
            }
            Self::PersistDraft { account, key, text } => {
                dbg_struct_arm!(f, PersistDraft, exhaustive, account, key, text)
            }
            Self::ClearDraft { account, key } => {
                dbg_struct_arm!(f, ClearDraft, exhaustive, account, key)
            }
            Self::PersistMessages {
                account,
                messages,
                views: _,
            } => dbg_struct_arm!(f, PersistMessages, exhaustive, account, messages),
            Self::PersistSidebarChange { account, change } => {
                dbg_struct_arm!(f, PersistSidebarChange, exhaustive, account, change)
            }
            Self::FetchMedia { account, url } => {
                dbg_struct_arm!(f, FetchMedia, exhaustive, account, url => "url_len": url.len())
            }
            Self::Notify {
                account,
                conversation,
                message_id,
            } => dbg_struct_arm!(f, Notify, exhaustive, account, conversation, message_id),
            Self::SetTrayBadge { count } => dbg_struct_arm!(f, SetTrayBadge, exhaustive, count),
            Self::DeleteMessagesLocal {
                account,
                message_ids,
            } => dbg_struct_arm!(f, DeleteMessagesLocal, exhaustive, account, message_ids),
            Self::UpdateMessageLocal { account, update } => {
                dbg_struct_arm!(f, UpdateMessageLocal, exhaustive, account, update)
            }
            Self::MoveMessagesLocal {
                account,
                message_ids,
                conversation,
            } => dbg_struct_arm!(
                f,
                MoveMessagesLocal,
                exhaustive,
                account,
                message_ids,
                conversation
            ),
            Self::UpdateMessageFlagsLocal {
                account,
                message_ids,
                all,
                op,
                flag,
            } => dbg_struct_arm!(
                f,
                UpdateMessageFlagsLocal,
                exhaustive,
                account,
                message_ids,
                all,
                op,
                flag
            ),
            Self::UpdateReactionLocal {
                account,
                message_id,
                add,
                user_id,
                emoji_name,
                emoji_code,
                reaction_type,
            } => dbg_struct_arm!(
                f,
                UpdateReactionLocal,
                exhaustive,
                account,
                message_id,
                add,
                user_id,
                emoji_name,
                emoji_code,
                reaction_type
            ),
            Self::AppendSubmessageLocal {
                account,
                submessage,
            } => dbg_struct_arm!(f, AppendSubmessageLocal, exhaustive, account, submessage),
            Self::ReconcileCachedMessages {
                account,
                conversation,
                messages,
                views: _,
                found_oldest,
                found_newest,
                keep_live_ids,
            } => dbg_struct_arm!(
                f,
                ReconcileCachedMessages,
                exhaustive,
                account,
                conversation,
                messages,
                found_oldest,
                found_newest,
                keep_live_ids
            ),
            Self::ReconcileConversationRange {
                account,
                conversation,
                kept_ids,
                min_id,
                before_id,
                found_oldest,
                live_ids,
            } => {
                dbg_struct_arm!(f, ReconcileConversationRange, exhaustive, account, conversation => ConversationIds(conversation), kept_ids, min_id, before_id, found_oldest, live_ids)
            }
            Self::SetConversationFoundOldest {
                account,
                conversation,
                oldest_message_id,
            } => {
                dbg_struct_arm!(f, SetConversationFoundOldest, exhaustive, account, conversation => ConversationIds(conversation), oldest_message_id)
            }
            Self::UploadAvatar { account, path } => {
                dbg_struct_arm!(f, UploadAvatar, exhaustive, account, path => "path_len": path.as_os_str().len())
            }
            Self::SearchLocal { account, query } => {
                dbg_struct_arm!(f, SearchLocal, exhaustive, account, query => "query_len": query.len())
            }
            Self::SearchAllOrganizations { search, reread } => {
                dbg_struct_arm!(f, SearchAllOrganizations, exhaustive, search, reread => "reread_len": reread.len())
            }
            Self::PersistAutoMarkRead { account, enabled } => {
                dbg_struct_arm!(f, PersistAutoMarkRead, exhaustive, account, enabled)
            }
            Self::PersistDmInboxFlags { account, flags } => {
                dbg_struct_arm!(f, PersistDmInboxFlags, exhaustive, account, flags)
            }
        }
    }
}

/// Applies `input` to `state` and returns the effects to run.
pub fn reduce(state: &mut AppState, input: ModelInput) -> Vec<Effect> {
    let may_change_unread = !matches!(
        &input,
        ModelInput::Tick { .. }
            | ModelInput::Ui(
                UiAction::EditDraft { .. }
                    | UiAction::SetNewTopicName { .. }
                    | UiAction::UpdateEditContent(_)
            )
    );
    let unread_before = may_change_unread.then(|| state.total_unread());
    let accounts_before = state.accounts.len();
    let mut fx = Vec::new();
    match input {
        ModelInput::Server(account, envelope) => {
            let now = state.now();
            let changed = changed_messages(&envelope.event);
            let was_edited = matches!(
                &envelope.event,
                ZulipEvent::UpdateMessage {
                    rendering_only: false,
                    ..
                }
            );
            let renamed = renamed_user(&envelope.event);
            let flag_change = flag_event_change(&envelope.event);
            if let Some(acct) = state.account_mut(&account) {
                acct.last_event_id = Some(envelope.id);
                apply_event(acct, now, envelope.event, &mut fx);
            }
            if let Some(user) = renamed {
                rename_in_all_org_hits(state, &account, user);
            }
            if let Some((ids, all, add, flag)) = flag_change {
                update_flags_in_all_org_hits(state, &account, &ids, all, add, &flag);
            }
            if was_edited {
                all_orgs::forget_edited(state, &account, &changed);
            }
            // Last, so that the searches read the cache after the change reached it.
            all_orgs::refresh(
                state,
                |h| h.account_id == account && changed.contains(&h.message.id),
                &mut fx,
            );
        }
        ModelInput::Response { account, response } => {
            reduce_response(state, account, response, &mut fx);
        }
        ModelInput::QueueReset(q) => {
            let now = state.now();
            if let Some(acct) = state.account_mut(&q.account) {
                queue_reset(acct, now, &q, &mut fx);
            }
            // The supervisor dropped its fetches. Events kept the answers current only if the old
            // queue lived until now.
            let planned = q.planned_replacement;
            let lost = |server| !planned || server == ServerSearch::Waiting;
            all_orgs::server_is_back(state, &q.account, lost, &mut fx);
        }
        ModelInput::AccountSignedIn(signed_in) => {
            account_signed_in(state, signed_in, &mut fx);
        }
        ModelInput::CachedMessagesLoaded(c) => {
            if let Some(acct) = state.account_mut(&c.account) {
                acct.apply_cached_messages(&c.conversation, c.messages, c.found_oldest);
            }
        }
        ModelInput::ConnectionChanged(c) => {
            let now = state.now();
            if let Some(acct) = state.account_mut(&c.account) {
                let was = std::mem::replace(&mut acct.connection, c.state);
                if c.state == ConnectionState::Connected && was != c.state {
                    refetch_failed(acct, &mut fx);
                    outbox::connected(acct, now, &mut fx);
                    all_orgs::server_is_back(state, &c.account, |_| false, &mut fx);
                }
            }
        }
        ModelInput::Ui(action) => {
            ui_action(state, action, &mut fx);
            // A new search, or another Account on screen.
            all_orgs::run_due(state, &mut fx);
        }
        ModelInput::DraftLoaded(d) => {
            if let Some(acct) = state.account_mut(&d.account)
                && !d.text.0.is_empty()
            {
                acct.drafts.insert(d.key, d.text);
                acct.draft_revision += 1;
            }
        }
        ModelInput::DraftReceived(received) => receive_draft(state, received, &mut fx),
        ModelInput::MessageReceived {
            account,
            conversation,
            text,
        } => {
            let now = state.now();
            let key = DraftKey::Conversation(conversation.clone());
            if let Some(acct) = state.account_mut(&account)
                && outbox::queue(
                    acct,
                    key.clone(),
                    conversation,
                    text.0.clone(),
                    now,
                    &mut fx,
                )
                .is_err()
            {
                receive_draft(state, DraftLoaded { account, key, text }, &mut fx);
            }
        }
        ModelInput::OutboxLoaded { account, entries } => {
            let now = state.now();
            if let Some(acct) = state.account_mut(&account) {
                outbox::loaded(acct, entries, now, &mut fx);
            }
        }
        ModelInput::Tick { now_ms, unix_secs } => {
            state.now_ms = now_ms;
            state.unix_secs = unix_secs;
            let now = state.now();
            for acct in &mut state.accounts {
                prune_typing(acct, now_ms);
                let idle = acct.outgoing_typing.as_ref().is_some_and(|t| {
                    now_ms.saturating_sub(t.last_edited_ms) >= acct.typing_stopped_wait_ms
                });
                if idle {
                    stop_typing(acct, &mut fx);
                }
                outbox::drain(acct, now, &mut fx);
            }
        }
        ModelInput::UploadStarted { account, key } => {
            if let Some(acct) = state.account_mut(&account) {
                acct.upload_state = UploadState::Uploading;
                acct.upload_target_moved.take_if(|(from, _)| *from == key);
            }
        }
        ModelInput::FileUploaded {
            account,
            key,
            filename,
            result,
        } => {
            if let Some(acct) = state.account_mut(&account) {
                let key = match &acct.upload_target_moved {
                    Some((from, to)) if *from == key => to.clone(),
                    _ => key,
                };
                match result {
                    Ok(url) => {
                        acct.upload_state = UploadState::Idle;
                        let mut text = acct.drafts.get(&key).cloned().unwrap_or_default();
                        if text
                            .0
                            .chars()
                            .next_back()
                            .is_some_and(|c| !c.is_whitespace())
                        {
                            text.0.push(' ');
                        }
                        text.0.push_str(&upload_link(&filename, &url));
                        acct.drafts.insert(key.clone(), text.clone());
                        acct.draft_revision += 1;
                        fx.push(Effect::PersistDraft { account, key, text });
                    }
                    Err(reason) => acct.upload_state = UploadState::Failed { reason },
                }
            }
        }
        ModelInput::AvatarUpdated { account, result } => {
            if let Some(acct) = state.account_mut(&account) {
                apply_avatar_result(acct, true, result);
            }
        }
        ModelInput::PresenceUpdated {
            account,
            presences,
            server_timestamp,
        } => {
            let now_ms = state.now_ms;
            if let Some(acct) = state.account_mut(&account) {
                acct.merge_presence(presences);
                acct.note_server_time(server_timestamp, now_ms);
            }
        }
        ModelInput::LocalSearchLoaded {
            account,
            query,
            messages,
        } => {
            let view = ActiveView::Search { query };
            if let Some(acct) = state
                .account_mut(&account)
                .filter(|a| a.feed_loading && a.active_view.as_ref() == Some(&view))
            {
                acct.apply_feed_page(messages, false);
                acct.search_is_local = true;
            }
        }
        ModelInput::AllOrganizationsSearchLoaded {
            search,
            reread,
            hits,
            skipped_accounts,
        } => all_orgs::cache_searched(state, &search, hits, reread, skipped_accounts),
        ModelInput::AutoMarkReadLoaded { account, enabled } => {
            if let Some(acct) = state.account_mut(&account) {
                acct.auto_mark_read = enabled;
            }
        }
        ModelInput::DmInboxFlagsLoaded { account, flags } => {
            if let Some(acct) = state.account_mut(&account) {
                acct.dm_inbox_flags = flags;
            }
        }
    }
    for acct in &mut state.accounts {
        outbox::settle(acct);
    }
    if let Some(unread_before) = unread_before {
        let unread_after = state.total_unread();
        if unread_after != unread_before || state.accounts.len() != accounts_before {
            fx.push(Effect::SetTrayBadge {
                count: u32::try_from(unread_after).unwrap_or(u32::MAX),
            });
        }
    }
    fx
}

struct HistoryPageLoaded {
    account: AccountId,
    conversation: ConversationKey,
    messages: Vec<MessageDto>,
    before_id: Option<MessageId>,
    found_oldest: bool,
    found_newest: bool,
}

fn apply_avatar_result(
    acct: &mut AccountState,
    uploaded: bool,
    result: Result<Option<String>, AvatarError>,
) {
    acct.avatar_update_state = match result {
        Ok(url) => {
            if let Some(me) = acct.user_id {
                acct.own_avatar_source = if uploaded {
                    url.as_deref()
                        .map(str::trim)
                        .filter(|u| !u.is_empty())
                        .map(|_| "U".to_owned())
                } else {
                    Some("G".to_owned())
                };
                acct.set_avatar(me, url);
            }
            AvatarUpdateState::Idle
        }
        Err(reason) => AvatarUpdateState::Failed(reason),
    };
}

fn reduce_response(
    state: &mut AppState,
    account: AccountId,
    response: AccountResponse,
    fx: &mut Vec<Effect>,
) {
    match response {
        AccountResponse::HistoryLoaded {
            conversation,
            before_id,
            messages,
            found_oldest,
            found_newest,
        } => {
            if let Some(acct) = state.account_mut(&account) {
                history_loaded(
                    acct,
                    HistoryPageLoaded {
                        account,
                        conversation,
                        messages,
                        before_id,
                        found_oldest,
                        found_newest,
                    },
                    fx,
                );
            }
            let mut searches = Vec::new();
            all_orgs::refresh(
                state,
                |h| fx.iter().any(|e| reconciles(e, h)),
                &mut searches,
            );
            fx.append(&mut searches);
        }
        AccountResponse::HistoryFailed {
            conversation,
            before_id,
            error,
        } => {
            if let Some(acct) = state.account_mut(&account) {
                let page = HistoryPage::from(before_id);
                acct.page_fetches.fail_history(&conversation, page);
                if acct.active_conversation.as_ref() == Some(&conversation) {
                    if let Some(id) = before_id {
                        acct.older_asked.remove(&id);
                    }
                    acct.history_error = Some(error);
                    if !acct.history_retry.contains(&page) {
                        acct.history_retry.push(page);
                    }
                }
            }
        }
        AccountResponse::FeedLoaded {
            view,
            generation,
            mut messages,
            found_oldest,
            ..
        } => {
            let Some(acct) = state.account_mut(&account) else {
                return;
            };
            let changes = acct.page_fetches.finish_feed(generation);
            if awaits_feed(acct, &view, generation) {
                let page_empty = messages.is_empty();
                let oldest_in_page = messages.iter().map(|m| MessageId(m.id)).min();
                replay_over(acct, &changes, &mut messages);
                let mut learned = false;
                for dto in &messages {
                    learned |= acct.learn_names_from_message(dto);
                }
                if learned {
                    persist_sidebar(acct, SidebarChange::RequestSnapshot, fx);
                }
                let views: Vec<MessageView> = messages
                    .iter()
                    .filter_map(|dto| MessageView::from_dto(dto, &acct.realm_url))
                    .collect();
                let persist_views = (!messages.is_empty()).then(|| views.clone());
                let found_oldest = found_oldest || page_empty;
                if acct.feed_loading_older && !acct.feed_loading {
                    acct.apply_older_feed_page(views, found_oldest);
                    if let Some(min) = oldest_in_page {
                        acct.feed_oldest_id = Some(
                            acct.feed_oldest_id
                                .map_or(min, |existing| existing.min(min)),
                        );
                    }
                } else {
                    // Server feeds hold only live arrivals while loading; local search results
                    // are not live and are replaced.
                    let merge_live = !acct.search_is_local;
                    acct.apply_feed_page(views, merge_live);
                    acct.feed_found_oldest = found_oldest;
                    if let Some(min) = oldest_in_page {
                        acct.feed_oldest_id = Some(
                            acct.feed_oldest_id
                                .map_or(min, |existing| existing.min(min)),
                        );
                    }
                }
                acct.search_is_local = false;
                if let Some(views) = persist_views {
                    fx.push(Effect::PersistMessages {
                        account,
                        messages,
                        views,
                    });
                }
            }
        }
        AccountResponse::FeedFailed {
            view,
            generation,
            error,
        } => {
            if let Some(acct) = state.account_mut(&account) {
                acct.page_fetches.finish_feed(generation);
                if awaits_feed(acct, &view, generation) {
                    let was_initial = acct.feed_loading;
                    acct.feed_loading = false;
                    acct.feed_loading_older = false;
                    acct.feed_dropped.clear();
                    if was_initial || acct.feed_messages.is_empty() {
                        acct.feed_error = Some(error);
                    }
                }
            }
        }
        AccountResponse::RecentDmsLoaded { messages } => {
            if let Some(acct) = state.account_mut(&account) {
                recent_dms_loaded(acct, messages, fx);
            }
        }
        AccountResponse::RecentDmsFailed { .. } => {
            if let Some(acct) = state.account_mut(&account) {
                acct.page_fetches.fail_recent_dms();
            }
        }
        AccountResponse::AllOrgSearchFetched { search, messages } => {
            all_orgs::server_answered(state, account, &search, messages, fx);
        }
        AccountResponse::AllOrgSearchFetchFailed { search, .. } => {
            all_orgs::server_failed(state, &account, &search, fx);
        }
        AccountResponse::TopicsLoaded { channel_id, topics } => {
            if let Some(acct) = state.account_mut(&account) {
                acct.topics_errors.remove(&channel_id);
                acct.topics_pending.remove(&channel_id);
                acct.apply_topics(channel_id, topics);
                let list = acct.topics.get(&channel_id).cloned().unwrap_or_default();
                persist_sidebar(
                    acct,
                    SidebarChange::ReplaceChannelTopics(channel_id, list),
                    fx,
                );
            }
        }
        AccountResponse::TopicStartLoaded {
            channel_id,
            topic,
            messages,
        } => {
            if let Some(acct) = state.account_mut(&account) {
                topic_starts::loaded(acct, channel_id, &topic, messages, fx);
            }
        }
        AccountResponse::TopicStartFailed {
            channel_id, topic, ..
        } => {
            if let Some(acct) = state.account_mut(&account) {
                topic_starts::failed(acct, channel_id, &topic, fx);
            }
        }
        AccountResponse::TopicsFailed { channel_id, error } => {
            if let Some(acct) = state.account_mut(&account) {
                acct.topics_pending.remove(&channel_id);
                acct.topics_errors.insert(channel_id, error);
            }
        }
        AccountResponse::SendFinished { local_id, result } => {
            let now = state.now();
            if let Some(acct) = state.account_mut(&account) {
                outbox::send_finished(acct, &local_id, result, now, fx);
            }
        }
        AccountResponse::SentLookedUp { local_id, result } => {
            let now = state.now();
            if let Some(acct) = state.account_mut(&account) {
                outbox::sent_looked_up(acct, &local_id, result, now, fx);
            }
        }
        AccountResponse::ReplyFinished { .. } => {
            // Standalone notification replies carry no Draft or outbox entry; `app` alerts on
            // failure directly.
        }
        AccountResponse::MessageLocated { message_id, result } => {
            if let Some(acct) = state.account_mut(&account) {
                message_located(acct, message_id, result, fx);
            }
        }
        AccountResponse::RawMessageLoaded { message_id, result } => {
            if let Some(edit) = state
                .account_mut(&account)
                .and_then(|a| a.editing.as_mut())
                .filter(|e| e.message_id == message_id && e.loading)
            {
                edit.loading = false;
                match result {
                    Ok(raw) => {
                        edit.loaded = true;
                        edit.content = DraftText(raw);
                        edit.error = None;
                    }
                    Err(e) => edit.error = Some(e),
                }
            }
        }
        AccountResponse::EditMessageFinished { message_id, result } => {
            if let Some(acct) = state.account_mut(&account)
                && acct
                    .editing
                    .as_ref()
                    .is_some_and(|e| e.message_id == message_id)
            {
                match result {
                    Ok(()) => acct.editing = None,
                    Err(e) => {
                        if let Some(edit) = acct.editing.as_mut() {
                            edit.saving = false;
                            edit.error = Some(e);
                        }
                    }
                }
            }
        }
        AccountResponse::DeleteMessageFinished { message_id, result } => {
            let (now_ms, unix_secs) = (state.now_ms, state.unix_secs);
            if let Some(acct) = state.account_mut(&account) {
                match result {
                    Ok(()) => {
                        if acct
                            .editing
                            .as_ref()
                            .is_some_and(|e| e.message_id == message_id)
                        {
                            acct.editing = None;
                        }
                    }
                    Err(DeleteFailure::Request(e)) => {
                        acct.write_error = Some(WriteError::DeleteFailed(e));
                    }
                    Err(DeleteFailure::Unexplained) => {
                        acct.write_error = Some(WriteError::Delete(DeleteError::Unexplained));
                    }
                    Err(DeleteFailure::Gone) => {
                        acct.write_error = Some(WriteError::Delete(DeleteError::Gone));
                    }
                    Err(DeleteFailure::Refused {
                        sent_at,
                        sender,
                        channel,
                    }) => {
                        let reason = delete_refusal_reason(
                            acct, sent_at, sender, channel, now_ms, unix_secs,
                        );
                        acct.write_error = Some(WriteError::Delete(reason));
                    }
                }
            }
        }
        AccountResponse::ReactionFinished { result, .. }
        | AccountResponse::SubmessagePosted { result, .. }
        | AccountResponse::ChannelSubscriptionFinished { result, .. } => {
            if let (Some(acct), Err(e)) = (state.account_mut(&account), result) {
                acct.write_error = Some(WriteError::Other(e));
            }
        }
        AccountResponse::AvatarUpdated { uploaded, result } => {
            if let Some(acct) = state.account_mut(&account) {
                apply_avatar_result(acct, uploaded, result);
            }
        }
        AccountResponse::PresenceEnabledUpdated { enabled, result } => {
            if let Some(acct) = state.account_mut(&account) {
                let value = &mut acct.user_presence_enabled;
                acct.presence_update.finish(value, enabled, result);
            }
        }
        AccountResponse::StatusUpdated { status, result } => {
            if let Some(acct) = state.account_mut(&account) {
                let value = &mut acct.own_status;
                acct.status_update.finish(value, status, result);
            }
        }
        AccountResponse::FlagsUpdated {
            message_ids,
            op,
            flag,
            result,
        } => {
            if let Some(acct) = state.account_mut(&account) {
                settle_flags(acct, &message_ids, &flag, op, result.is_ok());
                if let Err(e) = result {
                    acct.write_error = Some(WriteError::Other(e));
                }
            }
        }
        AccountResponse::TopicVisibilityUpdated {
            channel_id,
            topic,
            previous_policy,
            result,
        } => {
            if let Some(acct) = state.account_mut(&account) {
                let key = (channel_id, topic.to_lowercase());
                if let Some(policy) = crate::pending::finish_in(
                    &mut acct.policy_writes,
                    &key,
                    previous_policy,
                    result.is_ok(),
                ) {
                    acct.unread.set_topic_policy(channel_id, &topic, policy);
                    persist_sidebar(
                        acct,
                        SidebarChange::SetTopicPolicy {
                            channel_id,
                            topic,
                            policy,
                        },
                        fx,
                    );
                }
                if let Err(e) = result {
                    acct.write_error = Some(WriteError::Other(e));
                }
            }
        }
        AccountResponse::ChannelMuteUpdated {
            channel_id,
            previous_muted,
            result,
        } => {
            if let Some(acct) = state.account_mut(&account) {
                if let Some(muted) = crate::pending::finish_in(
                    &mut acct.channel_mute_writes,
                    &channel_id,
                    previous_muted,
                    result.is_ok(),
                ) {
                    set_channel_muted(acct, channel_id, muted, fx);
                }
                if let Err(e) = result {
                    acct.write_error = Some(WriteError::Other(e));
                }
            }
        }
        AccountResponse::ChannelColorUpdated {
            channel_id,
            previous_color,
            result,
        } => {
            if let Some(acct) = state.account_mut(&account) {
                if let Some(color) = crate::pending::finish_in(
                    &mut acct.channel_color_writes,
                    &channel_id,
                    previous_color,
                    result.is_ok(),
                ) {
                    set_channel_color(acct, channel_id, color, fx);
                }
                if let Err(e) = result {
                    acct.write_error = Some(WriteError::Other(e));
                }
            }
        }
        AccountResponse::ReminderCreated { deliver_at, result } => {
            if let Some(acct) = state.account_mut(&account) {
                match result {
                    Ok(()) => acct.reminder_set_for = Some(deliver_at),
                    Err(e) => acct.write_error = Some(WriteError::Other(e)),
                }
            }
        }
        AccountResponse::ScheduledMessageCreated {
            draft_key,
            deliver_at,
            result,
        } => {
            if let Some(acct) = state.account_mut(&account) {
                let sent = acct.pending_schedules.remove(&draft_key);
                match result {
                    Ok(()) => {
                        acct.scheduled_set_for = Some(deliver_at);
                        let unchanged = sent.as_deref().is_some_and(|s| {
                            acct.drafts.get(&draft_key).is_some_and(|d| d.0.trim() == s)
                        });
                        if unchanged {
                            acct.drafts.remove(&draft_key);
                            acct.draft_revision = acct.draft_revision.wrapping_add(1);
                            if let DraftKey::NewTopic { channel_id } = &draft_key {
                                acct.new_topic_names.remove(channel_id);
                            }
                            fx.push(Effect::ClearDraft {
                                account: acct.id.clone(),
                                key: draft_key,
                            });
                        }
                    }
                    Err(e) => acct.write_error = Some(WriteError::Other(e)),
                }
            }
        }
    }
}

/// Applies an initial or re-auth sign-in: builds (or replaces) the Account while keeping
/// in-memory new-topic names, composer draft revision, and outbox entries across re-auth, restores
/// saved Drafts/outbox/auto-mark-read, applies the `/register` snapshot, and requests a sidebar
/// snapshot without starting network reads (the live supervisor's first `QueueReset` starts them).
fn account_signed_in(state: &mut AppState, signed_in: AccountSignedIn, fx: &mut Vec<Effect>) {
    let now = state.now();
    let id = signed_in.account;
    let mut acct = AccountState::new(id.clone(), signed_in.realm_url);
    acct.realm_icon_url = signed_in.realm_icon_url;
    match state.account_mut(&id) {
        Some(old) => {
            acct.new_topic_names = std::mem::take(&mut old.new_topic_names);
            // The composer reloads its text when this changes.
            acct.draft_revision = old.draft_revision + 1;
            // Kept from memory, where also an entry is that could not be saved. The supervisor
            // that was sending one is stopping.
            let outbox = std::mem::take(&mut old.outbox);
            acct.outbox = outbox.into_iter().map(OutboxEntry::after_restart).collect();
            *old = acct;
        }
        None => state.accounts.push(acct),
    }
    if let Some(acct) = state.account_mut(&id) {
        if let Some(enabled) = signed_in.auto_mark_read {
            acct.auto_mark_read = enabled;
        }
        for (key, text) in signed_in.drafts {
            if !text.0.is_empty() {
                acct.drafts.insert(key, text);
                acct.draft_revision += 1;
            }
        }
        if !signed_in.saved_outbox.is_empty() {
            // The Account is still offline until its supervisor registers, so `outbox::loaded`
            // merges and sorts without sending yet.
            outbox::loaded(acct, signed_in.saved_outbox, now, fx);
        }
        acct.apply_register(&signed_in.register);
        acct.note_server_time(signed_in.register.server_timestamp, now.ms);
        persist_sidebar(acct, SidebarChange::RequestSnapshot, fx);
    }
    if signed_in.select_account && state.account(&id).is_some() {
        state.active_account = Some(id);
    }
}

/// Applies a fresh `/register` snapshot and fetches what the snapshot does not hold. What the
/// user is looking at comes first: a server with the default rate limit answers about 200
/// requests a minute, and there is one Topic list per Channel.
fn queue_reset(acct: &mut AccountState, now: Now, q: &QueueReset, fx: &mut Vec<Effect>) {
    if !q.planned_replacement {
        outbox::queue_lost(acct);
    }
    acct.typing.clear();
    // The old queue is gone, and the server forgot its typing state with it.
    acct.outgoing_typing = None;
    if !q.planned_replacement {
        acct.presence.clear();
    }
    acct.apply_register(&q.register);
    acct.note_server_time(q.register.server_timestamp, now.ms);
    persist_sidebar(acct, SidebarChange::RequestSnapshot, fx);
    // The supervisor drops its fetches before it registers again.
    let mut stale_topics = std::mem::take(&mut acct.topics_pending);
    stale_topics.extend(std::mem::take(&mut acct.topics_errors).into_keys());
    acct.topic_starts.queue_replaced(!q.planned_replacement);
    let mut pages = acct.page_fetches.clear(acct.active_conversation.as_ref());
    // The fetch lane was aborted, so no answer is coming for an in-flight older feed page.
    acct.feed_loading_older = false;
    pages.append(&mut acct.history_retry);
    acct.history_error = None;
    if !q.planned_replacement {
        acct.detached_from_live = false;
        acct.messages.begin_resync();
        acct.older_asked.clear();
        pages.clear();
    }
    if acct.messages.is_awaiting_resync() {
        pages.retain(|p| *p != HistoryPage::Newest);
        pages.insert(0, HistoryPage::Newest);
    }
    fetch_pages_again(acct, pages, fx);
    let feed_is_current = !acct.feed_loading && acct.feed_error.is_none() && !acct.search_is_local;
    if let Some(view) = acct.active_view.clone()
        && !(q.planned_replacement && feed_is_current)
        // Its other Organizations have nothing to do with this queue.
        && !matches!(view, ActiveView::AllOrganizationsSearch { .. })
    {
        start_feed(acct, view, fx);
    }
    // A preview still to be read from the cache is not on screen, and says nothing here.
    let previews_are_current = acct.dm_conversations.iter().all(|dm| match &dm.preview {
        Some(p) => p.message_id >= dm.max_message_id,
        None => acct.deferred_dm_previews.contains(&dm.key),
    });
    // A stale fetch was dropped with the old queue or had failed. The previews can all have the
    // newest message then and still miss an edit made while this client was away.
    if !q.planned_replacement || acct.recent_dms_stale || !previews_are_current {
        fx.push(fetch_recent_dms(acct));
    }
    let channels: Vec<ChannelId> = acct
        .channels
        .values()
        .filter(|c| c.subscribed)
        .map(|c| c.id)
        // Events kept the lists current, except those that were on their way or had failed.
        .filter(|id| {
            !q.planned_replacement || !acct.topics.contains_key(id) || stale_topics.contains(id)
        })
        .collect();
    fx.extend(channels.into_iter().filter_map(|c| fetch_topics(acct, c)));
    // A register answer means that the Account is connected, so no change to it follows.
    if !q.planned_replacement {
        outbox::connected(acct, now, fx);
    }
}

/// Requests the newest Direct Messages. Events are kept from now on, to be replayed over them.
fn fetch_recent_dms(acct: &mut AccountState) -> Effect {
    let mut query = GetMessagesQuery::newest(vec![NarrowTerm::is("dm")], RECENT_DMS_PAGE);
    query.allow_empty_topic_name = acct.feature_level >= 334;
    acct.page_fetches.begin_recent_dms();
    acct.recent_dms_stale = true;
    Effect::Request {
        account: acct.id.clone(),
        request: AccountRequest::FetchRecentDms { query },
    }
}

/// Fills the previews of the Direct Message list and caches the messages.
fn recent_dms_loaded(acct: &mut AccountState, mut messages: Vec<MessageDto>, fx: &mut Vec<Effect>) {
    let changes = acct.page_fetches.finish_recent_dms();
    acct.recent_dms_stale = false;
    replay_over(acct, &changes, &mut messages);
    messages.retain(|dto| {
        matches!(conversation_of(dto), Some(ConversationKey::DirectMessage(users)) if !users.is_empty())
    });
    let mut views = Vec::with_capacity(messages.len());
    for dto in &messages {
        acct.learn_names_from_message(dto);
        if let Some(view) = MessageView::from_dto(dto, &acct.realm_url) {
            acct.apply_dm_preview(&view.conversation, DmPreview::from(&view));
            views.push(view);
        }
    }
    if !messages.is_empty() {
        fx.push(Effect::PersistMessages {
            account: acct.id.clone(),
            messages,
            views,
        });
        // Conversations nobody has opened yet are persisted through the sidebar snapshot.
        persist_sidebar(acct, SidebarChange::RequestSnapshot, fx);
    }
}

/// Updates the preview of a Direct Message Conversation from the page fetched for its newest
/// messages. `complete` says that the server had no newer ones. A shown message that is newer than
/// all of them, and did not arrive while the page was in flight (`live`), was then deleted while
/// this client was away.
fn preview_from_page(
    acct: &mut AccountState,
    conversation: &ConversationKey,
    views: &[MessageView],
    complete: bool,
    live: &BTreeSet<MessageId>,
) {
    let of_conv = views.iter().filter(|v| &v.conversation == conversation);
    let newest = of_conv.max_by_key(|v| v.id);
    if complete
        && let Some(dm) = acct
            .dm_conversations
            .iter_mut()
            .find(|d| &d.key == conversation)
    {
        dm.preview.take_if(|shown| {
            newest.is_none_or(|v| v.id < shown.message_id) && !live.contains(&shown.message_id)
        });
    }
    if let Some(view) = newest {
        acct.apply_dm_preview(conversation, DmPreview::from(view));
    }
}

/// Replaces the previews that show a deleted message: with the newest message left if the
/// Conversation is open at its newest messages, else with nothing. During a resync the window can
/// still be the one from before it, which was scrolled back or misses what arrived since.
fn drop_deleted_previews(acct: &mut AccountState, deleted: &[MessageId]) {
    let window =
        (!acct.detached_from_live && !acct.messages.is_awaiting_resync()).then_some(&acct.messages);
    for dm in &mut acct.dm_conversations {
        if dm
            .preview
            .as_ref()
            .is_some_and(|p| deleted.contains(&p.message_id))
        {
            dm.preview = window
                .filter(|w| w.conversation.as_ref() == Some(&dm.key))
                .and_then(|w| w.iter().next_back())
                .map(DmPreview::from);
        }
        if deleted.contains(&dm.max_message_id) {
            dm.max_message_id = dm.preview.as_ref().map_or(MessageId(0), |p| p.message_id);
        }
    }
}

/// Fetches again what failed, and runs a search on the server whose results came from the local
/// cache. Call it only when connected.
fn refetch_failed(acct: &mut AccountState, fx: &mut Vec<Effect>) {
    acct.history_error = None;
    let pages = std::mem::take(&mut acct.history_retry);
    fetch_pages_again(acct, pages, fx);
    if (acct.feed_error.is_some() || acct.search_is_local)
        && let Some(view) = acct.active_view.clone()
    {
        start_feed(acct, view, fx);
    }
    acct.topic_starts.clear_failed();
    let channels = std::mem::take(&mut acct.topics_errors);
    fx.extend(channels.into_keys().filter_map(|c| fetch_topics(acct, c)));
    if acct.recent_dms_stale && !acct.page_fetches.is_fetching_recent_dms() {
        fx.push(fetch_recent_dms(acct));
    }
}

/// Fetches pages of the open Conversation that failed or were dropped, each one once. The window
/// can have lost its oldest messages since, and with them the anchor of an older page: that page
/// is asked for from where the window starts now. An anchor above the start of the window is
/// kept, even when its message is gone, because the rows below it are cached ones that the page
/// has to join.
fn fetch_pages_again(acct: &mut AccountState, pages: Vec<HistoryPage>, fx: &mut Vec<Effect>) {
    let Some(conv) = acct.active_conversation.clone() else {
        return;
    };
    let front = acct.messages.id_range().map(|(oldest, _)| oldest);
    let mut asked = Vec::new();
    for page in pages {
        let page = match (page, front) {
            (HistoryPage::Before(anchor), Some(front)) if anchor < front => {
                HistoryPage::Before(front)
            }
            _ => page,
        };
        if !asked.contains(&page) {
            asked.push(page);
            if let HistoryPage::Before(anchor) = page {
                acct.older_asked.insert(anchor);
            }
            fx.push(fetch_history(acct, conv.clone(), page));
        }
    }
}

/// Whether the active feed is waiting for the page of `view` with this generation.
fn awaits_feed(acct: &AccountState, view: &ActiveView, generation: u64) -> bool {
    (acct.feed_loading || acct.feed_loading_older)
        && acct.feed_generation == generation
        && acct.active_view.as_ref() == Some(view)
}

/// Applies the events that overtook a page to the page.
pub(crate) fn replay_over(acct: &AccountState, changes: &[LiveChange], page: &mut Vec<MessageDto>) {
    replay(changes, page, |id| {
        acct.channels.get(&id).map(|c| c.name.clone())
    });
}

fn history_loaded(acct: &mut AccountState, mut h: HistoryPageLoaded, fx: &mut Vec<Effect>) {
    let page = HistoryPage::from(h.before_id);
    let changes = acct.page_fetches.finish_history(&h.conversation, page);
    adopt_topic_case(acct, &mut h, fx);
    let page_min = h.messages.iter().map(|m| MessageId(m.id)).min();
    let mut messages = h.messages;
    replay_over(acct, &changes, &mut messages);

    // Deletions and moves recorded since the resync began belong to the window's
    // Conversation; pages for any other Conversation are taken as they are.
    let same_conv = acct.messages.conversation.as_ref() == Some(&h.conversation);
    let resync = same_conv && acct.messages.is_awaiting_resync();
    if resync {
        messages.retain(|m| !acct.messages.is_deleted_since_resync(MessageId(m.id)));
    }
    if same_conv {
        acct.history_retry.retain(|p| *p != page);
        if acct.history_retry.is_empty() {
            acct.history_error = None;
        }
    }
    let asked = same_conv && h.before_id.is_some_and(|id| acct.older_asked.remove(&id));
    let mut learned = false;
    for dto in &messages {
        learned |= acct.learn_names_from_message(dto);
    }
    if learned {
        persist_sidebar(acct, SidebarChange::RequestSnapshot, fx);
    }
    let views: Vec<MessageView> = messages
        .iter()
        .filter_map(|dto| MessageView::from_dto(dto, &acct.realm_url))
        .collect();
    let max_id = views
        .iter()
        .filter(|v| v.conversation == h.conversation)
        .map(|v| v.id)
        .max();
    if let Some(id) = max_id {
        acct.note_conversation(&h.conversation, id);
    }
    let kept_ids = sorted_ids(messages.iter().map(|m| m.id));
    let live = arrivals(&changes, &h.conversation);
    let newest = page == HistoryPage::Newest;
    // An older page could only bring back an old message after the shown one was deleted.
    if newest && matches!(h.conversation, ConversationKey::DirectMessage(_)) {
        preview_from_page(acct, &h.conversation, &views, h.found_newest, &live);
    }
    // Not `page_min`, which can have been deleted or moved away while the page was in flight. When
    // nothing is left before the anchor, the anchor is the first message.
    let of_conv = views.iter().filter(|v| v.conversation == h.conversation);
    let first = of_conv.map(|v| v.id).min().or(h.before_id);
    let save_found_oldest = cache_found_oldest(h.found_oldest, newest, first, &kept_ids, &live)
        .map(|found_oldest| Effect::SetConversationFoundOldest {
            account: h.account.clone(),
            conversation: h.conversation.clone(),
            oldest_message_id: first.filter(|_| found_oldest),
        });
    if resync && h.found_newest && page == HistoryPage::Newest {
        // The window knows only what arrived since it was opened. When the page was requested on
        // an earlier visit, `live` has the rest.
        let persist_views = views.clone();
        let mut keep_live_ids = acct.messages.finish_resync(views, h.found_oldest);
        keep_live_ids.extend(live.iter().filter(|id| kept_ids.binary_search(id).is_err()));
        keep_live_ids.sort_unstable();
        keep_live_ids.dedup();
        clear_found_oldest_if_missed(&mut acct.messages, &live);
        acct.detached_from_live = false;
        fx.push(Effect::ReconcileCachedMessages {
            account: h.account,
            conversation: h.conversation,
            messages,
            views: persist_views,
            found_oldest: h.found_oldest,
            found_newest: h.found_newest,
            keep_live_ids,
        });
        fx.extend(save_found_oldest);
        return;
    }
    // An empty page that did not reach the oldest message says nothing about any range.
    if let Some(before_id) = h.before_id
        && (page_min.is_some() || h.found_oldest)
    {
        let min_id = page_min.filter(|_| !h.found_oldest);
        if same_conv {
            acct.messages.retain_range(min_id, before_id, |id| {
                kept_ids.binary_search(&id).is_ok() || live.contains(&id)
            });
        }
        fx.push(Effect::ReconcileConversationRange {
            account: h.account.clone(),
            conversation: h.conversation.clone(),
            kept_ids: kept_ids.clone(),
            min_id,
            before_id,
            found_oldest: h.found_oldest,
            live_ids: live
                .iter()
                .copied()
                .filter(|id| *id < before_id && min_id.is_none_or(|min| *id >= min))
                .collect(),
        });
    }
    let persist_views = (!messages.is_empty()).then(|| views.clone());
    if same_conv {
        if h.found_newest && page == HistoryPage::Newest {
            // A detached window takes the newest page only if the two meet. Otherwise the
            // messages between them would be missing without a trace.
            let meets = acct
                .messages
                .id_range()
                .zip(page_min)
                .is_some_and(|((_, newest), min)| min <= newest);
            if meets || !acct.detached_from_live {
                // Nor may one that arrived after the server built the page: a detached window
                // did not take it. The next page has it.
                let missed = acct.detached_from_live
                    && live.iter().any(|id| {
                        kept_ids.binary_search(id).is_err() && !acct.messages.contains(*id)
                    });
                acct.detached_from_live = missed;
                // Before the page goes in: trimming the window for it takes this back. A page that
                // stops short of the first message says nothing about a window that starts
                // earlier.
                let front = acct.messages.id_range().map(|(oldest, _)| oldest);
                if h.found_oldest || page_min.is_some_and(|min| front.is_none_or(|f| min <= f)) {
                    acct.messages.set_found_oldest(h.found_oldest);
                }
                for view in views {
                    acct.messages.upsert(view);
                }
                if missed {
                    fx.push(fetch_history(acct, h.conversation, HistoryPage::Newest));
                }
            }
        } else if resync {
            // The newest page will replace the window.
            for view in views {
                acct.messages.upsert(view);
            }
        } else {
            // The page ends just before its anchor, and the window starts at the anchor or, once
            // cached rows are in, below it. A window that starts above it is not next to the
            // page: it was filled anew or lost its oldest messages since.
            let front = acct.messages.id_range().map(|(oldest, _)| oldest);
            match h.before_id.zip(front) {
                Some((before, front)) if before < front => {
                    // Nothing says whether messages are missing between the page and the window,
                    // so ask from where the window starts now. Only for a page the user asked
                    // for: this one is not in `older_asked`, so it is never followed by another.
                    if asked {
                        let page = HistoryPage::Before(front);
                        fx.push(fetch_history(acct, h.conversation, page));
                    }
                }
                _ => {
                    // Rows below the page came from the cache. Nothing says what lies between
                    // them and the page, and the next older page starts from the window's oldest
                    // message, so a hole above it would never be filled.
                    if let Some(min) = page_min.filter(|_| !h.found_oldest) {
                        acct.messages.retain_range(None, min, |_| false);
                        // The window starts where the page does, which is not at the first
                        // message.
                        acct.messages.set_found_oldest(false);
                    }
                    acct.detached_from_live |= acct.messages.insert_older(views);
                    if h.found_oldest {
                        acct.messages.set_found_oldest(true);
                    }
                }
            }
        }
        // A message moved in after the server built the page is missing from it, and the window
        // may start later than that message.
        clear_found_oldest_if_missed(&mut acct.messages, &live);
        attach_if_empty(acct, fx);
    }
    if let Some(views) = persist_views {
        fx.push(Effect::PersistMessages {
            account: h.account,
            messages,
            views,
        });
    }
    fx.extend(save_found_oldest);
}

/// Clears `found_oldest` if `live` contains a message absent from `messages` that is older than
/// the window's oldest message (or if the window is empty).
fn clear_found_oldest_if_missed(messages: &mut crate::MessageWindow, live: &BTreeSet<MessageId>) {
    let front = messages.id_range().map(|(oldest, _)| oldest);
    if live
        .iter()
        .any(|id| !messages.contains(*id) && front.is_none_or(|front| *id < front))
    {
        messages.set_found_oldest(false);
    }
}

/// Whether the cache has the first message of a Conversation once a page is in it, or `None` when
/// the page does not say. `found_oldest` is what the server said, `newest` that this is the newest
/// page, `first` the smallest ID in it, or the message that an empty older page ends before, and
/// `kept_ids` all IDs in it. `live` are the messages that came into the Conversation while the page
/// was in flight.
fn cache_found_oldest(
    found_oldest: bool,
    newest: bool,
    first: Option<MessageId>,
    kept_ids: &[MessageId],
    live: &BTreeSet<MessageId>,
) -> Option<bool> {
    if !found_oldest {
        // An older page that stops short of the first message changes nothing.
        return newest.then_some(false);
    }
    // One moved in after the server built the page may be older than the whole page. A new message
    // is not, even if the page is empty.
    let missed = live
        .iter()
        .any(|id| kept_ids.binary_search(id).is_err() && first.is_none_or(|first| *id < first));
    Some(!missed)
}

pub(crate) fn narrow_for(acct: &AccountState, conv: &ConversationKey) -> Vec<NarrowTerm> {
    match conv {
        ConversationKey::ChannelTopic { channel_id, topic } => {
            vec![
                NarrowTerm::channel(channel_id.0),
                NarrowTerm::topic(topic.clone()),
            ]
        }
        ConversationKey::DirectMessage(_) => {
            let users = conv.dm_recipients(acct.user_id).unwrap_or_default();
            vec![NarrowTerm::dm(&users)]
        }
    }
}

/// Points the window at the newest messages of the open Conversation and requests them.
pub(crate) fn jump_to_latest(acct: &mut AccountState, fx: &mut Vec<Effect>) {
    let Some(conv) = acct.active_conversation.clone() else {
        return;
    };
    acct.detached_from_live = false;
    acct.history_error = None;
    acct.history_retry.clear();
    acct.older_asked.clear();
    acct.messages.reset(Some(conv.clone()));
    fx.push(fetch_history(acct, conv, HistoryPage::Newest));
}

/// Leaves the detached state when deletions or moves emptied the window: no page can meet an
/// empty window. The newest messages exist all the same, so they are fetched.
fn attach_if_empty(acct: &mut AccountState, fx: &mut Vec<Effect>) {
    if acct.detached_from_live && acct.messages.is_empty() {
        jump_to_latest(acct, fx);
    }
}

/// Requests a history page. Events are kept from now on, to be replayed over it.
fn fetch_history(
    acct: &mut AccountState,
    conversation: ConversationKey,
    page: HistoryPage,
) -> Effect {
    let mut query = GetMessagesQuery::newest(narrow_for(acct, &conversation), HISTORY_PAGE);
    if let HistoryPage::Before(id) = page {
        query.anchor = Anchor::Message(id.0);
        query.include_anchor = false;
    }
    query.allow_empty_topic_name = acct.feature_level >= 334;
    acct.page_fetches.begin_history(conversation.clone(), page);
    Effect::Request {
        account: acct.id.clone(),
        request: AccountRequest::FetchHistory {
            conversation,
            query,
        },
    }
}

/// A Topic list refresh for `channel`, if the user is subscribed to it.
fn fetch_topics(acct: &mut AccountState, channel: ChannelId) -> Option<Effect> {
    acct.channels.get(&channel).filter(|c| c.subscribed)?;
    acct.topics_pending.insert(channel);
    Some(Effect::Request {
        account: acct.id.clone(),
        request: AccountRequest::FetchChannelTopics {
            channel_id: channel,
            allow_empty_topic_name: acct.feature_level >= 334,
        },
    })
}

fn sorted_ids(ids: impl IntoIterator<Item = u64>) -> Vec<MessageId> {
    let mut ids: Vec<MessageId> = ids.into_iter().map(MessageId).collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

fn has_flag(flags: &[String], flag: &str) -> bool {
    flags.iter().any(|f| f == flag)
}

fn is_wildcard_mention(flags: &[String]) -> bool {
    has_flag(flags, "stream_wildcard_mentioned") || has_flag(flags, "topic_wildcard_mentioned")
}

/// Whether `flags` hold a direct mention, and a wildcard one. A direct mention wins over a
/// wildcard one, as for new messages.
fn mention_marks(flags: &[String]) -> (bool, bool) {
    let mentioned = has_flag(flags, "mentioned");
    (mentioned, !mentioned && is_wildcard_mention(flags))
}

/// Records the mention marks of an unread message from its flags.
fn set_mentions(acct: &mut AccountState, id: MessageId, flags: &[String]) {
    let (mentioned, wildcard) = mention_marks(flags);
    acct.unread.set_mention(id, mentioned);
    acct.unread.set_wildcard_mention(id, wildcard);
}

fn remove_typer(acct: &mut AccountState, conv: &ConversationKey, user: UserId) {
    if let Some(entries) = acct.typing.get_mut(conv) {
        entries.retain(|e| e.user_id != user);
        if entries.is_empty() {
            acct.typing.remove(conv);
        }
    }
}

fn prune_typing(acct: &mut AccountState, now_ms: u64) {
    acct.typing.retain(|_, entries| {
        entries.retain(|e| e.expires_at_ms > now_ms);
        !entries.is_empty()
    });
}

fn apply_event(acct: &mut AccountState, now: Now, event: ZulipEvent, fx: &mut Vec<Effect>) {
    let now_ms = now.ms;
    match event {
        ZulipEvent::Message {
            message,
            flags,
            local_message_id,
        } => {
            let id = MessageId(message.id);
            let view = message_event(acct, message, flags, fx);
            outbox::message_arrived(
                acct,
                id,
                view.as_ref(),
                local_message_id.as_deref(),
                now,
                fx,
            );
        }
        ZulipEvent::UpdateMessage {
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
        } => {
            if let (Some(id), Some(html)) = (message_id, rendered_content) {
                content_edit(
                    acct,
                    MessageId(id),
                    html,
                    rendering_only,
                    edit_timestamp,
                    fx,
                );
            }
            if let (Some(id), Some(flags)) = (message_id, flags) {
                let id = MessageId(id);
                let flags = normalize_flags(flags);
                acct.page_fetches.record(|| LiveChange::FlagsSet {
                    id,
                    flags: flags.clone(),
                });
                acct.star_writes.remove(&id);
                if acct.unread.is_unread(id) {
                    set_mentions(acct, id, &flags);
                } else {
                    let (mentioned, wildcard) = mention_marks(&flags);
                    acct.unread.set_pending_mentions(id, mentioned, wildcard);
                }
                if has_flag(&flags, "starred") {
                    acct.starred_ids.insert(id);
                } else {
                    acct.starred_ids.remove(&id);
                    if acct.active_view == Some(ActiveView::Starred) {
                        acct.drop_from_feed(id);
                    }
                }
                acct.update_open_message(id, |view| view.flags = flags.clone());
            }
            if subject.is_some() || new_stream_id.is_some() {
                let ids = if message_ids.is_empty() {
                    sorted_ids(message_id)
                } else {
                    sorted_ids(message_ids)
                };
                let target_channel = new_stream_id.or(stream_id).map(ChannelId);
                if let (Some(channel), Some(topic)) = (target_channel, subject.or(orig_subject)) {
                    let old = stream_id.map(ChannelId);
                    move_messages(acct, ids, old, channel, topic, fx);
                }
                persist_sidebar(acct, SidebarChange::RequestSnapshot, fx);
            }
        }
        ZulipEvent::DeleteMessage {
            message_ids,
            message_id,
            stream_id,
            ..
        } => {
            let ids = sorted_ids(message_ids.into_iter().chain(message_id));
            if ids.is_empty() {
                return;
            }
            acct.page_fetches
                .record(|| LiveChange::Deleted(ids.clone()));
            acct.unread.mark_read(&ids);
            for id in &ids {
                acct.star_writes.remove(id);
                acct.messages.remove(*id);
                acct.messages.note_live_delete(*id);
                acct.drop_from_feed(*id);
                acct.starred_ids.remove(id);
            }
            acct.topic_starts.forget_messages(&ids);
            drop_deleted_previews(acct, &ids);
            attach_if_empty(acct, fx);
            fx.push(Effect::DeleteMessagesLocal {
                account: acct.id.clone(),
                message_ids: ids,
            });
            if let Some(effect) = stream_id.and_then(|c| fetch_topics(acct, ChannelId(c))) {
                fx.push(effect);
            }
            persist_sidebar(acct, SidebarChange::RequestSnapshot, fx);
        }
        ZulipEvent::Reaction {
            op,
            message_id,
            user_id,
            emoji_name,
            emoji_code,
            reaction_type,
        } => {
            let add = match op.as_str() {
                "add" => true,
                "remove" => false,
                _ => return,
            };
            let id = MessageId(message_id);
            let user = UserId(user_id);
            acct.page_fetches.record(|| LiveChange::Reaction {
                id,
                add,
                reaction: ReactionDto {
                    emoji_name: emoji_name.clone(),
                    emoji_code: emoji_code.clone(),
                    reaction_type: reaction_type.clone(),
                    user_id,
                },
            });
            acct.update_open_message(id, |view| {
                if add {
                    view.add_reaction(&reaction_type, &emoji_code, &emoji_name, user);
                } else {
                    view.remove_reaction(&reaction_type, &emoji_code, user);
                }
            });
            fx.push(Effect::UpdateReactionLocal {
                account: acct.id.clone(),
                message_id: id,
                add,
                user_id: user,
                emoji_name,
                emoji_code,
                reaction_type,
            });
        }
        ZulipEvent::Submessage {
            message_id,
            sender_id,
            submessage_id,
            msg_type,
            content,
        } => {
            let sub = SubmessageDto {
                id: submessage_id,
                message_id,
                sender_id,
                msg_type,
                content,
            };
            acct.page_fetches
                .record(|| LiveChange::Submessage(sub.clone()));
            acct.update_open_message(MessageId(message_id), |view| {
                view.apply_submessage(sub.clone());
            });
            fx.push(Effect::AppendSubmessageLocal {
                account: acct.id.clone(),
                submessage: sub,
            });
        }
        ZulipEvent::UpdateMessageFlags {
            op,
            flag,
            messages,
            all,
            message_details,
        } => {
            let ids: Vec<MessageId> = messages.into_iter().map(MessageId).collect();
            acct.page_fetches.record(|| LiveChange::FlagChanged {
                ids: ids.clone(),
                all,
                add: op == FlagOp::Add,
                flag: flag.clone(),
            });
            flags_event(acct, &ids, all, op, &flag, &message_details);
            fx.push(Effect::UpdateMessageFlagsLocal {
                account: acct.id.clone(),
                message_ids: ids,
                all,
                op,
                flag,
            });
        }
        ZulipEvent::UserTopic(t) => {
            if let Ok(policy) = VisibilityPolicy::try_from(t.visibility_policy) {
                let channel_id = ChannelId(t.stream_id);
                acct.policy_writes
                    .remove(&(channel_id, t.topic_name.to_lowercase()));
                acct.unread
                    .set_topic_policy(channel_id, &t.topic_name, policy);
                persist_sidebar(
                    acct,
                    SidebarChange::SetTopicPolicy {
                        channel_id,
                        topic: t.topic_name,
                        policy,
                    },
                    fx,
                );
            }
        }
        ZulipEvent::Subscription {
            op,
            stream_id,
            property,
            value,
            subscriptions,
            ..
        } => match op.as_str() {
            "add" => subscribe(acct, subscriptions, fx),
            "remove" => {
                let mut ids: Vec<ChannelId> = subscriptions
                    .iter()
                    .map(|s| ChannelId(s.stream_id))
                    .collect();
                if ids.is_empty() {
                    ids.extend(stream_id.map(ChannelId));
                }
                for id in &ids {
                    // Kept, so messages already loaded still show the Channel's name.
                    if let Some(ch) = acct.channels.get_mut(id) {
                        ch.subscribed = false;
                        ch.pinned = false;
                    }
                    if let Some(subscribed) = acct.archived_channels.get_mut(id) {
                        *subscribed = false;
                    }
                    acct.topics.remove(id);
                    acct.unread.remove_channel(*id);
                }
                if !ids.is_empty() {
                    persist_sidebar(acct, SidebarChange::RequestSnapshot, fx);
                }
            }
            "update" => {
                if let (Some(id), Some(property), Some(value)) = (stream_id, property, value) {
                    let update = SubscriptionUpdate {
                        flag: value.as_bool(),
                        text: value.as_str().map(str::to_owned),
                    };
                    update_subscription(acct, ChannelId(id), &property, update, fx);
                }
            }
            _ => {}
        },
        ZulipEvent::Typing {
            op,
            message_type,
            stream_id,
            topic,
            sender,
            recipients,
            ..
        } => {
            let Some(sender_id) = sender.map(|s| UserId(s.user_id)) else {
                return;
            };
            if Some(sender_id) == acct.user_id {
                return;
            }
            let Some(conv) = typing_conversation(
                acct,
                message_type.as_deref(),
                stream_id,
                topic,
                sender_id,
                &recipients,
            ) else {
                return;
            };
            match op.as_str() {
                "start" => {
                    let entry = TypingEntry {
                        user_id: sender_id,
                        expires_at_ms: now_ms.saturating_add(acct.typing_expiry_ms),
                    };
                    let entries = acct.typing.entry(conv).or_default();
                    match entries.binary_search_by_key(&sender_id, |e| e.user_id) {
                        Ok(i) => entries[i] = entry,
                        Err(i) => entries.insert(i, entry),
                    }
                }
                "stop" => remove_typer(acct, &conv, sender_id),
                _ => {}
            }
        }
        ZulipEvent::RealmEmoji(raw) => realm_emoji_event(acct, &raw, fx),
        ZulipEvent::RealmUser(raw) => realm_user_event(acct, &raw, fx),
        ZulipEvent::Stream(raw) => stream_event(acct, &raw, fx),
        ZulipEvent::Presence(raw) => {
            if let Some(event) = raw.parse_presence() {
                let entries = event.entries.into_iter();
                acct.merge_presence(entries.map(|(id, dto)| (UserId(id), dto.into())));
                acct.note_server_time(event.server_timestamp, now_ms);
            }
        }
        ZulipEvent::Realm(raw) => {
            if let Some(icon) = raw.parse_realm_icon() {
                acct.realm_icon_url =
                    custom_realm_icon(Some(&icon.icon_url), Some(&icon.icon_source));
            }
            if let Some(limit) = raw.parse_realm_message_delete_limit() {
                acct.message_delete_limit_secs = limit;
            }
            if let Some(disabled) = raw.parse_realm_avatar_changes_disabled() {
                acct.avatar_changes_disabled = disabled;
            }
        }
        ZulipEvent::UserSettings(raw) => {
            if let Some(enabled) = raw.parse_user_settings_presence_enabled() {
                acct.server_set_presence_enabled(enabled);
            }
        }
        ZulipEvent::UserStatus(raw) => {
            let me = acct.user_id;
            let parsed = raw.parse_user_status(|id| {
                let own = (me == Some(UserId(id))).then(|| acct.own_status.clone());
                own.unwrap_or_default().into()
            });
            if let Some((_, status)) = parsed.filter(|(id, _)| me == Some(UserId(*id))) {
                acct.server_set_own_status(status.into());
            }
        }
        // `Restart` included: the supervisor owns the connection state, and it replaces the
        // queue by itself when the server was upgraded.
        _ => {}
    }
}

/// Applies a `realm_user` event: a user joined, changed, or is no longer visible.
fn realm_user_event(acct: &mut AccountState, raw: &RawEvent, fx: &mut Vec<Effect>) {
    let change = match raw.parse_realm_user() {
        Some(RealmUserEvent::Add(dto)) => {
            let user = UserSummary::from_dto(&dto, true);
            acct.users.insert(user.id, user.clone());
            SidebarChange::UpsertUser(user)
        }
        Some(RealmUserEvent::Update(update)) => {
            let id = UserId(update.user_id);
            if update.is_active == Some(false) {
                acct.presence.remove(&id);
            }
            if acct.user_id == Some(id)
                && let Some(source) = update.avatar_source
            {
                acct.own_avatar_source = Some(source);
            }
            if let Some(avatar_url) = update.avatar_url {
                acct.set_avatar(id, avatar_url);
            }
            let Some(user) = acct.users.get_mut(&id) else {
                return;
            };
            let before = user.clone();
            if let Some(active) = update.is_active {
                user.is_active = active;
            }
            if let Some(name) = update.full_name {
                user.full_name = name;
            }
            // The cache has no avatars, so a change of nothing else is not worth a write.
            if (&user.full_name, user.is_active) == (&before.full_name, before.is_active) {
                return;
            }
            let user = user.clone();
            if user.full_name != before.full_name {
                let open = acct.messages.iter_mut().chain(&mut acct.feed_messages);
                for view in open
                    .chain(acct.topic_starts.messages_mut())
                    .filter(|v| v.sender_id == id)
                {
                    view.sender_name.clone_from(&user.full_name);
                }
                let previews = acct.dm_conversations.iter_mut();
                for preview in previews.filter_map(|dm| dm.preview.as_mut()) {
                    if preview.sender_id == id {
                        preview.sender_name.clone_from(&user.full_name);
                    }
                }
            }
            SidebarChange::UpsertUser(user)
        }
        Some(RealmUserEvent::Remove { user_id }) => {
            let id = UserId(user_id);
            acct.presence.remove(&id);
            if acct.users.remove(&id).is_none() {
                return;
            }
            SidebarChange::RemoveUser(id)
        }
        None => return,
    };
    persist_sidebar(acct, change, fx);
}

/// Applies a `stream` event: Channels appeared, changed, or are gone.
fn stream_event(acct: &mut AccountState, raw: &RawEvent, fx: &mut Vec<Effect>) {
    match raw.parse_stream() {
        Some(StreamEvent::Create(streams)) => {
            for dto in streams {
                let id = ChannelId(dto.stream_id);
                match acct.channels.get_mut(&id) {
                    Some(channel) => {
                        channel.name.clone_from(&dto.name);
                        channel.description.clone_from(&dto.description);
                        channel.invite_only = dto.invite_only;
                        channel_archived(acct, id, dto.is_archived, fx);
                    }
                    None => acct.put_channel(&dto, false, false),
                }
                persist_channel(acct, id, fx);
            }
        }
        Some(StreamEvent::Update { stream_id, change }) => {
            let id = ChannelId(stream_id);
            match change {
                StreamChange::Name(name) => {
                    let Some(channel) = acct.channels.get_mut(&id) else {
                        return;
                    };
                    channel.name = name;
                }
                StreamChange::Archived(archived) => {
                    if !channel_archived(acct, id, archived, fx) {
                        return;
                    }
                }
                // The cache holds neither of these two, so there is no row to save.
                StreamChange::Description(description) => {
                    if let Some(channel) = acct.channels.get_mut(&id) {
                        channel.description = description;
                    }
                    return;
                }
                StreamChange::InviteOnly(invite_only) => {
                    if let Some(channel) = acct.channels.get_mut(&id) {
                        channel.invite_only = invite_only;
                    }
                    return;
                }
                StreamChange::Other => return,
            }
            persist_channel(acct, id, fx);
        }
        Some(StreamEvent::Delete(ids)) => {
            for id in ids.into_iter().map(ChannelId) {
                acct.topics.remove(&id);
                acct.topics_errors.remove(&id);
                acct.archived_channels.remove(&id);
                acct.channel_mute_writes.remove(&id);
                acct.channel_color_writes.remove(&id);
                acct.unread.remove_channel(id);
                acct.unread.set_channel_archived(id, false);
                if acct.channels.remove(&id).is_some() {
                    persist_sidebar(acct, SidebarChange::RemoveChannel(id), fx);
                }
            }
        }
        None => {}
    }
}

/// Archives or unarchives a Channel, fetching the Topics of one that is back in the sidebar.
/// Returns whether anything changed.
fn channel_archived(
    acct: &mut AccountState,
    id: ChannelId,
    archived: bool,
    fx: &mut Vec<Effect>,
) -> bool {
    let changed = acct.set_channel_archived(id, archived);
    if changed && !archived {
        fx.extend(fetch_topics(acct, id));
    }
    changed
}

fn persist_channel(acct: &AccountState, id: ChannelId, fx: &mut Vec<Effect>) {
    if let Some(channel) = acct.channels.get(&id) {
        persist_sidebar(acct, SidebarChange::UpsertChannel(channel.clone()), fx);
    }
}

pub(crate) fn persist_sidebar(acct: &AccountState, change: SidebarChange, fx: &mut Vec<Effect>) {
    fx.push(Effect::PersistSidebarChange {
        account: acct.id.clone(),
        change,
    });
}

/// Applies a `realm_emoji` event: `add` and `update_one` carry one emoji, and the older `update`
/// carries the whole set. An emoji that does not parse keeps its previous entry, if any.
fn realm_emoji_event(acct: &mut AccountState, raw: &RawEvent, fx: &mut Vec<Effect>) {
    let before = acct.custom_emoji.clone();
    let mut emoji = before.clone();
    match raw.op.as_deref() {
        Some("update") => {
            let Some(all) = raw.fields.get("realm_emoji").and_then(|v| v.as_object()) else {
                return;
            };
            emoji = all
                .iter()
                .filter_map(|(id, value)| match RealmEmojiDto::deserialize(value) {
                    Ok(dto) => Some(CustomEmoji::from(dto)),
                    Err(_) => acct.custom_emoji.iter().find(|e| &e.id == id).cloned(),
                })
                .collect();
        }
        Some("add") => {
            let Some(Ok(dto)) = raw.fields.get("emoji").map(RealmEmojiDto::deserialize) else {
                return;
            };
            emoji.retain(|e| e.id != dto.id);
            emoji.push(dto.into());
        }
        // The server only ever changes `deactivated` this way.
        Some("update_one") => {
            let id = raw.fields.get("emoji_id").and_then(|v| v.as_str());
            let deactivated = raw
                .fields
                .get("data")
                .and_then(|d| d.get("deactivated"))
                .and_then(|v| v.as_bool());
            let (Some(id), Some(deactivated)) = (id, deactivated) else {
                return;
            };
            for e in emoji.iter_mut().filter(|e| e.id == id) {
                e.deactivated = deactivated;
            }
        }
        _ => return,
    }
    acct.set_custom_emoji(emoji);
    // There is no single-row custom emoji removal in zstore.
    if before
        .iter()
        .any(|b| !acct.custom_emoji.iter().any(|e| e.id == b.id))
    {
        persist_sidebar(acct, SidebarChange::RequestSnapshot, fx);
    } else {
        let changed: Vec<CustomEmoji> = acct
            .custom_emoji
            .iter()
            .filter(|e| !before.contains(e))
            .cloned()
            .collect();
        for emoji in changed {
            persist_sidebar(acct, SidebarChange::UpsertCustomEmoji(emoji), fx);
        }
    }
}

fn message_event(
    acct: &mut AccountState,
    mut message: MessageDto,
    flags: Vec<String>,
    fx: &mut Vec<Effect>,
) -> Option<MessageView> {
    message.flags = normalize_flags(flags);
    let mut learned = Vec::new();
    acct.learn_names_into(&message, &mut learned);
    for change in learned {
        persist_sidebar(acct, change, fx);
    }
    let conv = conversation_of(&message)?;
    let id = MessageId(message.id);
    remove_typer(acct, &conv, UserId(message.sender_id));
    acct.page_fetches.record(|| LiveChange::Arrived {
        id,
        conversation: conv.clone(),
    });
    if acct.messages.is_awaiting_resync() && acct.messages.conversation.as_ref() == Some(&conv) {
        acct.messages.note_live_insert(id);
    }
    let unread = !has_flag(&message.flags, "read");
    if unread {
        acct.unread.add_message(id, &conv);
        set_mentions(acct, id, &message.flags);
    }
    acct.note_conversation(&conv, id);
    acct.topic_starts.note_message_in(&conv, id);
    match &conv {
        ConversationKey::ChannelTopic { channel_id, topic } => {
            if let Some(meta) = acct
                .topics
                .get(channel_id)
                .and_then(|topics| topics.iter().find(|t| t.name == *topic))
            {
                persist_sidebar(
                    acct,
                    SidebarChange::UpsertTopicMeta(*channel_id, meta.clone()),
                    fx,
                );
            }
        }
        ConversationKey::DirectMessage(user_ids) => {
            if let Some(dm) = acct.dm_conversations.iter().find(|d| d.key == conv) {
                persist_sidebar(
                    acct,
                    SidebarChange::UpsertDm {
                        user_ids: user_ids.clone(),
                        max_message_id: dm.max_message_id,
                    },
                    fx,
                );
            }
        }
    }
    let notify = unread
        && Some(UserId(message.sender_id)) != acct.user_id
        && match &conv {
            ConversationKey::DirectMessage(_) => !acct.dm_inbox_flags.muted.contains(&conv),
            ConversationKey::ChannelTopic { channel_id, topic } => {
                has_flag(&message.flags, "mentioned")
                    || acct.unread.topic_policy(*channel_id, topic) == VisibilityPolicy::Followed
            }
        };
    if has_flag(&message.flags, "starred") {
        acct.starred_ids.insert(id);
    }
    let mut persist_views = Vec::new();
    let built_view = MessageView::from_dto(&message, &acct.realm_url);
    if let Some(view) = &built_view {
        persist_views.push(view.clone());
        if matches!(conv, ConversationKey::DirectMessage(_)) {
            acct.apply_dm_preview(&conv, DmPreview::from(view));
        }
        if feed_accepts(acct, &message.flags) {
            acct.feed_upsert(view.clone());
        }
        // A resync replaces the window, so messages for it are collected in any case.
        if !acct.detached_from_live || acct.messages.is_awaiting_resync() {
            acct.messages.upsert(view.clone());
        }
    }
    if notify {
        fx.push(Effect::Notify {
            account: acct.id.clone(),
            conversation: conv,
            message_id: id,
        });
    }
    fx.push(Effect::PersistMessages {
        account: acct.id.clone(),
        messages: vec![message],
        views: persist_views,
    });
    built_view
}

/// Whether a new message with `flags` belongs in the active feed view. Search results are
/// not matched live.
fn feed_accepts(acct: &AccountState, flags: &[String]) -> bool {
    match acct.active_view {
        Some(ActiveView::CombinedFeed) => true,
        Some(ActiveView::Mentions) => has_flag(flags, "mentioned") || is_wildcard_mention(flags),
        Some(ActiveView::Starred) => has_flag(flags, "starred"),
        _ => false,
    }
}

fn content_edit(
    acct: &mut AccountState,
    id: MessageId,
    html: String,
    rendering_only: bool,
    edit_timestamp: Option<i64>,
    fx: &mut Vec<Effect>,
) {
    acct.page_fetches.record(|| LiveChange::Edited {
        id,
        html: html.clone(),
        rendering_only,
        edit_timestamp,
    });
    let body = std::sync::Arc::new(zrender::parse_zulip_html(&html, &acct.realm_url));
    let plain_text = body.plain_text();
    let existing = acct.open_message(id).and_then(|v| v.last_edit_timestamp);
    let last_edit_timestamp = if rendering_only {
        existing
    } else {
        edit_timestamp.or(existing)
    };
    acct.update_open_message(id, |view| {
        view.body = body.clone();
        view.last_edit_timestamp = last_edit_timestamp;
    });
    let previews = acct.dm_conversations.iter_mut();
    for preview in previews.filter_map(|dm| dm.preview.as_mut()) {
        if preview.message_id == id {
            preview.preview_text = dm_preview_snippet(&plain_text);
        }
    }
    fx.push(Effect::UpdateMessageLocal {
        account: acct.id.clone(),
        update: LocalMessageUpdate {
            message_id: id,
            content_html: html,
            plain_text,
            last_edit_timestamp,
            rendering_only,
        },
    });
}

/// Applies a Topic or Channel move of `ids` to `topic` in `channel`.
fn move_messages(
    acct: &mut AccountState,
    ids: Vec<MessageId>,
    old_channel: Option<ChannelId>,
    channel: ChannelId,
    topic: String,
    fx: &mut Vec<Effect>,
) {
    let Some(max_id) = ids.last().copied() else {
        return;
    };
    acct.page_fetches.record(|| LiveChange::Moved {
        ids: ids.clone(),
        channel,
        topic: topic.clone(),
    });
    let target = ConversationKey::channel_topic(channel, topic.clone());
    if acct.is_subscribed(channel) {
        acct.unread.move_channel_messages(&ids, channel, &topic);
    } else {
        // The server leaves unsubscribed Channels out of `unread_msgs`.
        acct.unread.mark_read(&ids);
    }
    if acct.channels.get(&channel).is_some_and(|c| c.subscribed) {
        acct.note_topic(channel, &topic, max_id);
    }
    if acct.messages.conversation.as_ref() == Some(&target) {
        // They may have been recorded as gone by an earlier move during the same resync.
        for id in &ids {
            acct.messages.note_live_insert(*id);
        }
        // The newest page may not reach down to them, so older messages can be loaded again.
        let front = acct.messages.id_range().map(|(oldest, _)| oldest);
        if front.is_none_or(|front| ids.first().is_some_and(|id| *id < front)) {
            acct.messages.set_found_oldest(false);
        }
        // An empty detached window waits for the page a link asked for. The newest page could
        // not join it.
        if !(acct.detached_from_live && acct.messages.is_empty()) {
            fx.push(fetch_history(acct, target.clone(), HistoryPage::Newest));
        }
    } else {
        for id in &ids {
            acct.messages.remove(*id);
            acct.messages.note_live_delete(*id);
        }
        attach_if_empty(acct, fx);
    }
    for id in &ids {
        if let Some(view) = acct.feed_get_mut(*id) {
            view.conversation = target.clone();
        }
    }
    acct.topic_starts.forget_messages(&ids);
    if let Some(oldest) = ids.first() {
        acct.topic_starts.note_message_in(&target, *oldest);
    }
    let mut refresh: Vec<ChannelId> = old_channel.into_iter().collect();
    if old_channel != Some(channel) {
        refresh.push(channel);
    }
    fx.extend(refresh.into_iter().filter_map(|c| fetch_topics(acct, c)));
    fx.push(Effect::MoveMessagesLocal {
        account: acct.id.clone(),
        message_ids: ids,
        conversation: target,
    });
}

fn flags_event(
    acct: &mut AccountState,
    ids: &[MessageId],
    all: bool,
    op: FlagOp,
    flag: &str,
    details: &BTreeMap<String, FlagMessageDetail>,
) {
    let add = op == FlagOp::Add;
    if all {
        for view in acct.messages.iter_mut() {
            view.set_flag(flag, add);
        }
        for view in &mut acct.feed_messages {
            view.set_flag(flag, add);
        }
        for view in acct.topic_starts.messages_mut() {
            view.set_flag(flag, add);
        }
    } else {
        for id in ids {
            acct.update_open_message(*id, |view| view.set_flag(flag, add));
        }
    }
    if flag == "starred" {
        starred_event(acct, ids, all, add);
        return;
    }
    if flag != "read" {
        return;
    }
    match op {
        FlagOp::Add if all => acct.unread.mark_all_read(),
        FlagOp::Add => acct.unread.mark_read(ids),
        FlagOp::Remove => {
            for id in ids {
                let restored = match details.get(&id.0.to_string()) {
                    Some(detail) => detail_conversation(acct, detail).map(|conv| {
                        let flags = if detail.mentioned {
                            vec!["mentioned".to_owned()]
                        } else {
                            Vec::new()
                        };
                        (conv, flags)
                    }),
                    None => acct
                        .messages
                        .get(*id)
                        .map(|v| (v.conversation.clone(), v.flags.clone())),
                };
                if let Some((conv, flags)) = restored {
                    acct.unread.add_message(*id, &conv);
                    set_mentions(acct, *id, &flags);
                }
            }
        }
    }
}

/// Keeps `starred_ids` and the Starred view in step with a `starred` flag event.
fn starred_event(acct: &mut AccountState, ids: &[MessageId], all: bool, add: bool) {
    let starred_view = acct.active_view == Some(ActiveView::Starred);
    if all {
        acct.star_writes.clear();
    }
    for id in ids {
        acct.star_writes.remove(id);
    }
    match (add, all) {
        // The server never stars every message at once; there are no IDs to record.
        (true, true) => {}
        // The Starred view has no Conversation window to copy the message from; it shows
        // up on the next fetch.
        (true, false) => acct.starred_ids.extend(ids.iter().copied()),
        (false, true) => {
            acct.starred_ids.clear();
            if starred_view {
                acct.feed_messages.clear();
            }
        }
        (false, false) => {
            for id in ids {
                acct.starred_ids.remove(id);
                if starred_view {
                    acct.drop_from_feed(*id);
                }
            }
        }
    }
}

/// The Conversation named by one `message_details` entry.
fn detail_conversation(acct: &AccountState, d: &FlagMessageDetail) -> Option<ConversationKey> {
    match d.message_type.as_str() {
        "stream" | "channel" => Some(ConversationKey::channel_topic(
            ChannelId(d.stream_id?),
            d.topic.clone()?,
        )),
        "private" | "direct" => {
            let users = d.user_ids.iter().copied().map(UserId).chain(acct.user_id);
            match ConversationKey::direct_message(users) {
                ConversationKey::DirectMessage(u) if u.is_empty() => None,
                key => Some(key),
            }
        }
        _ => None,
    }
}

fn typing_conversation(
    acct: &AccountState,
    message_type: Option<&str>,
    stream_id: Option<u64>,
    topic: Option<String>,
    sender: UserId,
    recipients: &[TypingUserDto],
) -> Option<ConversationKey> {
    let channel = match message_type {
        Some("stream" | "channel") => true,
        Some("private" | "direct") => false,
        Some(_) => return None,
        None => stream_id.is_some(),
    };
    if channel {
        return Some(ConversationKey::channel_topic(
            ChannelId(stream_id?),
            topic?,
        ));
    }
    let users = recipients
        .iter()
        .map(|r| UserId(r.user_id))
        .chain([sender])
        .chain(acct.user_id);
    Some(ConversationKey::direct_message(users))
}

fn subscribe(acct: &mut AccountState, subs: Vec<SubscriptionDto>, fx: &mut Vec<Effect>) {
    let any = !subs.is_empty();
    for s in subs {
        let id = ChannelId(s.stream_id);
        acct.channel_mute_writes.remove(&id);
        acct.channel_color_writes.remove(&id);
        acct.unread.set_channel_muted(id, s.is_muted);
        acct.put_channel(&s, true, s.is_muted);
        fx.extend(fetch_topics(acct, id));
    }
    if any {
        persist_sidebar(acct, SidebarChange::RequestSnapshot, fx);
    }
}

/// The `value` of a `subscription` update event, read as a boolean or a string.
struct SubscriptionUpdate {
    flag: Option<bool>,
    text: Option<String>,
}

/// Shows a known Channel as muted or not and saves the change.
fn set_channel_muted(acct: &mut AccountState, id: ChannelId, muted: bool, fx: &mut Vec<Effect>) {
    let Some(channel) = acct.channels.get_mut(&id) else {
        return;
    };
    let changed = std::mem::replace(&mut channel.muted, muted) != muted;
    if channel.subscribed {
        acct.unread.set_channel_muted(id, muted);
    }
    if changed {
        persist_channel(acct, id, fx);
    }
}

/// Updates a known Channel's color and saves the change.
fn set_channel_color(
    acct: &mut AccountState,
    id: ChannelId,
    color: Option<String>,
    fx: &mut Vec<Effect>,
) {
    let Some(channel) = acct.channels.get_mut(&id) else {
        return;
    };
    let changed = std::mem::replace(&mut channel.color, color.clone()) != color;
    if changed {
        persist_channel(acct, id, fx);
    }
}

fn update_subscription(
    acct: &mut AccountState,
    id: ChannelId,
    property: &str,
    value: SubscriptionUpdate,
    fx: &mut Vec<Effect>,
) {
    // The server sends both of these for one change, with opposite values.
    if let ("is_muted" | "in_home_view", Some(flag)) = (property, value.flag) {
        acct.channel_mute_writes.remove(&id);
        set_channel_muted(acct, id, flag == (property == "is_muted"), fx);
        return;
    }
    if let ("color", Some(color)) = (property, value.text.as_deref()) {
        acct.channel_color_writes.remove(&id);
        set_channel_color(acct, id, Some(color.to_owned()), fx);
        return;
    }
    let Some(ch) = acct.channels.get_mut(&id) else {
        return;
    };
    let changed = match (property, value.flag, value.text) {
        ("pin_to_top", Some(pinned), _) if ch.subscribed => {
            std::mem::replace(&mut ch.pinned, pinned) != pinned
        }
        ("name", _, Some(name)) => std::mem::replace(&mut ch.name, name.clone()) != name,
        _ => false,
    };
    if changed {
        persist_channel(acct, id, fx);
    }
}

fn active_account_mut(state: &mut AppState) -> Option<&mut AccountState> {
    let id = state.active_account.clone()?;
    state.account_mut(&id)
}

/// The send and typing destination of `conv`.
pub(crate) fn destination(
    acct: &AccountState,
    conv: &ConversationKey,
) -> Option<MessageDestination> {
    match conv {
        ConversationKey::ChannelTopic { channel_id, topic } => Some(MessageDestination::Channel {
            channel_id: channel_id.0,
            topic: topic.clone(),
        }),
        ConversationKey::DirectMessage(_) => Some(MessageDestination::Direct {
            user_ids: conv.dm_recipients(acct.user_id)?,
        }),
    }
}

/// The request that sends `text`, without the whitespace around it, to `conv` with no Draft
/// involved, as a reply typed into a notification. `None` when the text is blank, the Account is
/// not connected (sends are online-only, ADR 0003), or it does not know the Channel.
pub fn reply_request(
    acct: &AccountState,
    conv: &ConversationKey,
    text: &str,
) -> Option<SendMessageRequest> {
    let content = text.trim();
    let known = match conv {
        ConversationKey::ChannelTopic { channel_id, .. } => acct.channels.contains_key(channel_id),
        ConversationKey::DirectMessage(users) => !users.is_empty(),
    };
    if content.is_empty() || acct.connection != ConnectionState::Connected || !known {
        return None;
    }
    Some(SendMessageRequest {
        to: destination(acct, conv)?,
        content: content.to_owned(),
        queue_id: None,
        local_id: None,
        read_by_sender: Some(true),
        idempotency_key: None,
    })
}

fn set_typing(acct: &AccountState, conv: &ConversationKey, op: TypingOp, fx: &mut Vec<Effect>) {
    if let Some(to) = destination(acct, conv) {
        fx.push(Effect::Request {
            account: acct.id.clone(),
            request: AccountRequest::SetTyping {
                request: TypingRequest { op, to },
            },
        });
    }
}

/// Tells the server the user stopped typing, if this client said they were.
pub(crate) fn stop_typing(acct: &mut AccountState, fx: &mut Vec<Effect>) {
    if let Some(t) = acct.outgoing_typing.take() {
        set_typing(acct, &t.conversation, TypingOp::Stop, fx);
    }
}

/// Sends typing notifications for an edit of the Draft of `conv` at `now_ms`, following
/// Zulip's protocol: `start` at most once per `typing_started_wait_ms` while the user keeps
/// typing, and `stop` when the Draft is cleared. [`ModelInput::Tick`] sends `stop` once the
/// user has been idle for `typing_stopped_wait_ms`.
fn note_draft_typing(
    acct: &mut AccountState,
    conv: ConversationKey,
    blank: bool,
    now_ms: u64,
    fx: &mut Vec<Effect>,
) {
    if blank {
        if acct
            .outgoing_typing
            .as_ref()
            .is_some_and(|t| t.conversation == conv)
        {
            stop_typing(acct, fx);
        }
        return;
    }
    if acct.connection != ConnectionState::Connected {
        return;
    }
    if acct
        .outgoing_typing
        .as_ref()
        .is_some_and(|t| t.conversation != conv)
    {
        stop_typing(acct, fx);
    }
    let wait = acct.typing_started_wait_ms;
    match acct.outgoing_typing.as_mut() {
        Some(t) if now_ms.saturating_sub(t.last_sent_ms) < wait => t.last_edited_ms = now_ms,
        _ => {
            set_typing(acct, &conv, TypingOp::Start, fx);
            acct.outgoing_typing = Some(OutgoingTypingState {
                conversation: conv,
                last_sent_ms: now_ms,
                last_edited_ms: now_ms,
            });
        }
    }
}

/// `[name](url)` for an uploaded file. The name has line breaks removed and Markdown link
/// brackets and backslashes escaped; the URL has spaces, parentheses, and line breaks
/// percent-encoded so the link stays intact.
fn upload_link(filename: &str, url: &str) -> String {
    let mut name = String::with_capacity(filename.len());
    for c in filename.chars() {
        match c {
            '\r' | '\n' => {}
            '\\' | '[' | ']' => {
                name.push('\\');
                name.push(c);
            }
            _ => name.push(c),
        }
    }
    if name.trim().is_empty() {
        name = "file".to_owned();
    }
    let mut target = String::with_capacity(url.len());
    for c in url.chars() {
        match c {
            ' ' => target.push_str("%20"),
            '(' => target.push_str("%28"),
            ')' => target.push_str("%29"),
            '\r' => target.push_str("%0D"),
            '\n' => target.push_str("%0A"),
            _ => target.push(c),
        }
    }
    format!("[{name}]({target})")
}

/// Tells why the server refused to delete a message that is still there. The server's own text
/// cannot: it is translated, and every case has the same code. An archived Channel refuses
/// every delete, and the time limit is only for the user's own messages. The server checks
/// permission before that limit, so [`DeleteError::TooLate`] can be either one and is worded so.
/// The server's clock is used when known.
fn delete_refusal_reason(
    acct: &AccountState,
    sent_at: Option<i64>,
    sender: Option<UserId>,
    channel: Option<ChannelId>,
    now_ms: u64,
    unix_secs: i64,
) -> DeleteError {
    if channel.is_some_and(|id| acct.archived_channels.contains_key(&id)) {
        return DeleteError::Archived;
    }
    if sender.is_some() && sender != acct.user_id {
        return DeleteError::NotAllowed;
    }
    let now = acct
        .server_clock_offset_secs
        .map_or(unix_secs, |offset| server_now_secs(offset, now_ms));
    let too_late = sent_at
        .zip(acct.message_delete_limit_secs)
        .is_some_and(|(sent, limit)| {
            u64::try_from(now.saturating_sub(sent)).is_ok_and(|age| age > limit)
        });
    if too_late {
        DeleteError::TooLate
    } else {
        DeleteError::NotAllowed
    }
}

/// Whether a write that needs the server can start; otherwise records `offline` as the
/// Account's write error.
fn require_online(acct: &mut AccountState, offline: &str) -> bool {
    let online = acct.connection == ConnectionState::Connected;
    if !online {
        acct.write_error = Some(WriteError::Other(offline.to_owned()));
    }
    online
}

/// Whether a change of the user's profile picture can start, and if so marks it as started. One runs
/// at a time, so the last answer is about the picture the user asked for last. Offline it fails at
/// once.
fn begin_avatar_update(acct: &mut AccountState) -> bool {
    if acct.avatar_changes_disabled || acct.avatar_update_state == AvatarUpdateState::Updating {
        return false;
    }
    let online = acct.connection == ConnectionState::Connected;
    acct.avatar_update_state = if online {
        AvatarUpdateState::Updating
    } else {
        AvatarUpdateState::Failed(AvatarError::Offline)
    };
    online
}

/// Whether a change of the user's own presence setting or status to `value` can start, and if so
/// marks it as started. One of each runs at a time. Offline it fails at once.
fn begin_own_update<T>(
    connection: ConnectionState,
    update: &mut OwnUpdateState<T>,
    value: T,
) -> bool {
    if matches!(update, OwnUpdateState::Updating(_)) {
        return false;
    }
    let online = connection == ConnectionState::Connected;
    *update = if online {
        OwnUpdateState::Updating(value)
    } else {
        OwnUpdateState::Failed(OwnUpdateError::Offline)
    };
    online
}

/// The name of a known Channel that is not archived. The server finds a Channel to subscribe to or
/// unsubscribe from by name.
fn channel_to_change(acct: &AccountState, id: ChannelId) -> Option<String> {
    let channel = acct.channels.get(&id);
    channel
        .filter(|_| !acct.archived_channels.contains_key(&id))
        .map(|channel| channel.name.clone())
}

/// Clears per-view state before the main pane switches to `next`. The send state stays: it names
/// its own Draft, so [`SendState::for_composer`] hides a failure everywhere else and shows it
/// again when the user returns.
fn leave_view(acct: &mut AccountState, next: Option<&ConversationKey>, fx: &mut Vec<Effect>) {
    acct.write_error = None;
    acct.reminder_set_for = None;
    acct.keeps_unread_until_view_changes = false;
    acct.history_error = None;
    acct.history_retry.clear();
    acct.older_asked.clear();
    acct.detached_from_live = false;
    acct.linked = None;
    acct.all_org_search_stale = false;
    acct.all_org_skipped.clear();
    if acct
        .outgoing_typing
        .as_ref()
        .is_some_and(|t| Some(&t.conversation) != next)
    {
        stop_typing(acct, fx);
    }
}

pub(crate) fn open_conversation(
    acct: &mut AccountState,
    conv: ConversationKey,
    fx: &mut Vec<Effect>,
) {
    show_conversation(acct, conv, HistoryPage::Newest, fx);
}

/// Makes `conv` the open Conversation and fills its window with `page`. Any other page than the
/// newest leaves the window detached from the newest messages, so live ones are not added after
/// it.
fn show_conversation(
    acct: &mut AccountState,
    conv: ConversationKey,
    page: HistoryPage,
    fx: &mut Vec<Effect>,
) {
    leave_view(acct, Some(&conv), fx);
    acct.set_active_view(Some(ActiveView::for_conversation(conv.clone())));
    acct.clear_feed(false);
    if page == HistoryPage::Newest {
        acct.messages.reset(Some(conv.clone()));
    } else {
        acct.messages.reset_detached(conv.clone());
        acct.detached_from_live = true;
    }
    fx.push(fetch_history(acct, conv.clone(), page));
    fx.push(Effect::OpenedConversation {
        account: acct.id.clone(),
        conversation: conv,
    });
}

/// The page that ends with the message `id`.
fn page_ending_with(id: MessageId) -> HistoryPage {
    HistoryPage::Before(MessageId(id.0.saturating_add(1)))
}

/// See [`UiAction::OpenMessage`].
fn open_message(
    acct: &mut AccountState,
    mut conv: ConversationKey,
    id: MessageId,
    at_message: bool,
    fx: &mut Vec<Effect>,
) {
    if let ConversationKey::ChannelTopic { channel_id, topic } = &conv
        && let Some(listed) = acct.listed_topic(*channel_id, topic)
    {
        conv = ConversationKey::channel_topic(*channel_id, listed.name.clone());
    }
    let loaded = acct.messages.conversation.as_ref() == Some(&conv) && acct.messages.contains(id);
    // A Direct Message never moves.
    let locating = !loaded
        && acct.connection == ConnectionState::Connected
        && matches!(conv, ConversationKey::ChannelTopic { .. });
    // A link without a message to show opens at the newest ones, so a detached window is left.
    let shown = loaded
        && acct.active_conversation.as_ref() == Some(&conv)
        && (at_message || !acct.detached_from_live);
    if !shown {
        let page = if at_message {
            page_ending_with(id)
        } else {
            HistoryPage::Newest
        };
        show_conversation(acct, conv.clone(), page, fx);
    }
    acct.linked = Some(LinkedMessage {
        conversation: conv,
        message_id: id,
        at_message,
        locating,
    });
    if locating {
        fx.push(Effect::Request {
            account: acct.id.clone(),
            request: AccountRequest::LocateMessage {
                message_id: id,
                allow_empty_topic_name: acct.feature_level >= 334,
            },
        });
    }
}

/// Follows a linked message to the Conversation the server has it in, while the user still looks
/// at the one the link named.
fn message_located(
    acct: &mut AccountState,
    id: MessageId,
    result: Result<Box<MessageDto>, String>,
    fx: &mut Vec<Effect>,
) {
    let Some(mut linked) = acct.linked.take_if(|l| l.message_id == id && l.locating) else {
        return;
    };
    linked.locating = false;
    if let Ok(dto) = &result
        && acct.learn_names_from_message(dto)
    {
        persist_sidebar(acct, SidebarChange::RequestSnapshot, fx);
    }
    let found = result.ok().and_then(|dto| conversation_of(&dto));
    if let Some(found) = found
        && found != linked.conversation
        && acct.active_conversation.as_ref() == Some(&linked.conversation)
    {
        let page = if linked.at_message {
            page_ending_with(id)
        } else {
            HistoryPage::Newest
        };
        show_conversation(acct, found.clone(), page, fx);
        linked.conversation = found;
    }
    acct.linked = Some(linked);
}

/// Takes the server's case for the name of the open Topic. A link can name a Topic in another
/// case, which the server takes for the same Topic and the window would not.
fn adopt_topic_case(acct: &mut AccountState, h: &mut HistoryPageLoaded, fx: &mut Vec<Effect>) {
    let ConversationKey::ChannelTopic { channel_id, topic } = &h.conversation else {
        return;
    };
    if acct.active_conversation.as_ref() != Some(&h.conversation) {
        return;
    }
    let lower = topic.to_lowercase();
    let mut found = None;
    for conv in h.messages.iter().filter_map(conversation_of) {
        if conv == h.conversation {
            return;
        }
        if let ConversationKey::ChannelTopic {
            channel_id: other,
            topic: name,
        } = &conv
            && other == channel_id
            && name.to_lowercase() == lower
        {
            found = Some(conv);
        }
    }
    let Some(found) = found else {
        return;
    };
    acct.set_active_view(Some(ActiveView::for_conversation(found.clone())));
    acct.messages.conversation = Some(found.clone());
    for message in acct.messages.iter_mut() {
        message.conversation = found.clone();
    }
    if let Some(linked) = &mut acct.linked {
        linked.conversation = found.clone();
    }
    fx.push(Effect::OpenedConversation {
        account: acct.id.clone(),
        conversation: found.clone(),
    });
    h.conversation = found;
}

/// The messages an event edits, moves, deletes, or adds a reaction or submessage to.
fn changed_messages(event: &ZulipEvent) -> Vec<MessageId> {
    match event {
        ZulipEvent::UpdateMessage {
            message_id,
            message_ids,
            ..
        }
        | ZulipEvent::DeleteMessage {
            message_id,
            message_ids,
            ..
        } => sorted_ids(message_ids.iter().copied().chain(*message_id)),
        ZulipEvent::Reaction { message_id, .. } | ZulipEvent::Submessage { message_id, .. } => {
            vec![MessageId(*message_id)]
        }
        _ => Vec::new(),
    }
}

/// The user an event gives a name.
fn renamed_user(event: &ZulipEvent) -> Option<UserId> {
    let ZulipEvent::RealmUser(raw) = event else {
        return None;
    };
    match raw.parse_realm_user()? {
        RealmUserEvent::Update(update) if update.full_name.is_some() => {
            Some(UserId(update.user_id))
        }
        _ => None,
    }
}

fn flag_event_change(event: &ZulipEvent) -> Option<(Vec<MessageId>, bool, bool, String)> {
    let ZulipEvent::UpdateMessageFlags {
        op,
        flag,
        messages,
        all,
        ..
    } = event
    else {
        return None;
    };
    Some((
        messages.iter().copied().map(MessageId).collect(),
        *all,
        *op == FlagOp::Add,
        flag.clone(),
    ))
}

fn update_flags_in_all_org_hits(
    state: &mut AppState,
    account: &AccountId,
    ids: &[MessageId],
    all: bool,
    add: bool,
    flag: &str,
) {
    for hit in state.accounts.iter_mut().flat_map(|a| &mut a.all_org_hits) {
        if &hit.account_id == account && (all || ids.contains(&hit.message.id)) {
            hit.message.set_flag(flag, add);
        }
    }
}

/// Puts the current name of the Account's `user` on the results they sent, in every Account's
/// all-Organizations search.
fn rename_in_all_org_hits(state: &mut AppState, account: &AccountId, user: UserId) {
    let Some(name) = state
        .account(account)
        .and_then(|a| a.users.get(&user))
        .map(|u| u.full_name.clone())
    else {
        return;
    };
    for hit in state.accounts.iter_mut().flat_map(|a| &mut a.all_org_hits) {
        if &hit.account_id == account && hit.message.sender_id == user {
            hit.message.sender_name.clone_from(&name);
        }
    }
}

/// Whether `effect` makes the cached row of `hit` match what the server has, which can delete it.
fn reconciles(effect: &Effect, hit: &CrossOrgHit) -> bool {
    let (account, conversation, in_range) = match effect {
        Effect::ReconcileCachedMessages {
            account,
            conversation,
            ..
        } => (account, conversation, true),
        Effect::ReconcileConversationRange {
            account,
            conversation,
            min_id,
            before_id,
            ..
        } => {
            let id = hit.message.id;
            let in_range = id < *before_id && min_id.is_none_or(|min| id >= min);
            (account, conversation, in_range)
        }
        _ => return false,
    };
    in_range && hit.account_id == *account && hit.message.conversation == *conversation
}

/// Handles [`UiAction::OpenView`].
fn open_view(acct: &mut AccountState, view: ActiveView, fx: &mut Vec<Effect>) {
    let view = match view {
        ActiveView::Conversation(conv)
        | ActiveView::Inbox {
            selected: Some(conv),
        } => return open_conversation(acct, conv, fx),
        view if view.search_query().is_some_and(|q| q.trim().is_empty()) => {
            ActiveView::CombinedFeed
        }
        other => other,
    };
    leave_view(acct, None, fx);
    acct.messages.reset(None);
    acct.set_active_view(Some(view.clone()));
    start_feed(acct, view, fx);
}

/// Requests a feed page under a new generation, so that the answer to an earlier request is no
/// longer accepted.
fn fetch_feed(
    acct: &mut AccountState,
    view: ActiveView,
    narrow: Vec<NarrowTerm>,
    before_id: Option<MessageId>,
) -> Effect {
    let page_size = if before_id.is_some() && view == ActiveView::CombinedFeed {
        COMBINED_FEED_OLDER_PAGE
    } else {
        HISTORY_PAGE
    };
    let mut query = GetMessagesQuery::newest(narrow, page_size);
    if let Some(id) = before_id {
        query.anchor = Anchor::Message(id.0);
        query.include_anchor = false;
    }
    query.allow_empty_topic_name = acct.feature_level >= 334;
    acct.feed_generation += 1;
    acct.page_fetches.begin_feed(acct.feed_generation);
    Effect::Request {
        account: acct.id.clone(),
        request: AccountRequest::FetchFeed {
            view,
            generation: acct.feed_generation,
            query,
        },
    }
}

fn receive_draft(state: &mut AppState, received: DraftLoaded, fx: &mut Vec<Effect>) {
    let DraftLoaded { account, key, text } = received;
    let Some(acct) = state.account_mut(&account) else {
        return;
    };
    let draft = acct.drafts.entry(key.clone()).or_default();
    let received = text.0;
    let below_typed_text = format!("\n\n{received}");
    if draft.0 != received && !draft.0.ends_with(&below_typed_text) {
        if draft.0.trim().is_empty() {
            draft.0 = received;
        } else {
            draft.0.truncate(draft.0.trim_end().len());
            draft.0.push_str(&below_typed_text);
        }
        let text = draft.clone();
        acct.draft_revision += 1;
        fx.push(Effect::PersistDraft { account, key, text });
    }
}

/// Empties the feed and requests the first page of `view`. Searches go to the server when
/// connected and to the local cache otherwise; all-Organizations searches wait for
/// [`all_orgs::run_due`]. Does nothing for Conversations, the selected one of the Inbox included.
fn start_feed(acct: &mut AccountState, view: ActiveView, fx: &mut Vec<Effect>) {
    acct.all_org_search_stale = false;
    let narrow = match &view {
        ActiveView::Conversation(_) | ActiveView::Inbox { selected: Some(_) } => return,
        ActiveView::Inbox { selected: None } | ActiveView::Unread | ActiveView::Drafts => {
            acct.clear_feed(false);
            return;
        }
        ActiveView::Channel(channel) => {
            acct.clear_feed(false);
            topic_starts::open(acct, *channel);
            return;
        }
        ActiveView::CombinedFeed => Vec::new(),
        ActiveView::Starred => vec![NarrowTerm::is("starred")],
        ActiveView::Mentions => vec![NarrowTerm::is("mentioned")],
        ActiveView::AllOrganizationsSearch { .. } => return all_orgs::start(acct),
        ActiveView::Search { query } => {
            let parsed = parse_search_query(query, acct);
            if acct.connection == ConnectionState::Connected {
                parsed.terms
            } else {
                let searches_cache = parsed.searches_cache();
                acct.clear_feed(searches_cache);
                if searches_cache {
                    fx.push(Effect::SearchLocal {
                        account: acct.id.clone(),
                        query: query.clone(),
                    });
                } else {
                    // The local search is over before it starts. The server gets the query once
                    // connected, as after any local search.
                    acct.search_is_local = true;
                }
                return;
            }
        }
    };
    acct.clear_feed(true);
    fx.push(fetch_feed(acct, view, narrow, None));
}

/// Marks `ids` read in the unread counts and on every in-memory copy of the messages, before
/// the server has confirmed it. [`settle_flags`] ends the wait.
fn mark_read_locally(acct: &mut AccountState, ids: &[MessageId]) {
    acct.unread.mark_read_pending(ids);
    for id in ids {
        acct.update_open_message(*id, |view| view.set_flag("read", true));
    }
}

/// Ends the wait for a `read` or `starred` change of `ids` made by this client, undoing it when
/// the server refused it. Messages that an event or a new snapshot has settled since are left
/// alone.
fn settle_flags(acct: &mut AccountState, ids: &[MessageId], flag: &str, op: FlagOp, ok: bool) {
    for &id in ids {
        match (flag, op) {
            ("read", FlagOp::Add) if ok => acct.unread.confirm_read(id),
            ("read", FlagOp::Add) => {
                if acct.unread.rollback_read(id) {
                    acct.update_open_message(id, |view| view.set_flag("read", false));
                }
            }
            ("read", FlagOp::Remove) if !ok => acct.keeps_unread_until_view_changes = false,
            ("starred", _) => {
                if let Some(starred) =
                    crate::pending::finish_in(&mut acct.star_writes, &id, op == FlagOp::Remove, ok)
                {
                    set_star(acct, id, starred);
                }
            }
            _ => {}
        }
    }
}

fn set_star(acct: &mut AccountState, id: MessageId, starred: bool) {
    if starred {
        acct.starred_ids.insert(id);
    } else {
        acct.starred_ids.remove(&id);
    }
    acct.update_open_message(id, |view| view.set_flag("starred", starred));
}

/// `s` as a JSON string literal.
fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The user's ID if they can post widget events: logged in and online. Records an offline
/// write error otherwise.
fn widget_writer(acct: &mut AccountState, offline: &str) -> Option<UserId> {
    let me = acct.user_id?;
    require_online(acct, offline).then_some(me)
}

fn post_widget(acct: &AccountState, message_id: MessageId, content: String, fx: &mut Vec<Effect>) {
    fx.push(Effect::Request {
        account: acct.id.clone(),
        request: AccountRequest::PostSubmessage {
            message_id,
            msg_type: "widget".to_owned(),
            content,
        },
    });
}

fn poll_of(acct: &AccountState, id: MessageId) -> Option<&crate::PollView> {
    match acct.open_message(id)?.widget.as_ref()? {
        WidgetView::Poll(poll) => Some(poll),
        WidgetView::Todo(_) => None,
    }
}

fn todo_of(acct: &AccountState, id: MessageId) -> Option<&crate::TodoView> {
    match acct.open_message(id)?.widget.as_ref()? {
        WidgetView::Todo(todo) => Some(todo),
        WidgetView::Poll(_) => None,
    }
}

const OFFLINE_WIDGET: &str = "Offline. Connect to update polls and todo lists.";

/// Handles the poll and todo actions of [`UiAction`].
fn widget_action(acct: &mut AccountState, action: UiAction, fx: &mut Vec<Effect>) {
    let Some(me) = widget_writer(acct, OFFLINE_WIDGET) else {
        return;
    };
    let content = match action {
        UiAction::PollVote {
            message_id,
            option_key,
        } => {
            let Some(option) = poll_of(acct, message_id)
                .and_then(|p| p.options.iter().find(|o| o.key == option_key))
            else {
                return;
            };
            let vote = if option.voter_ids.contains(&me) {
                -1
            } else {
                1
            };
            let content = format!(
                "{{\"type\":\"vote\",\"key\":{},\"vote\":{vote}}}",
                json_str(&option_key)
            );
            (message_id, content)
        }
        UiAction::PollAddOption {
            message_id,
            option_text,
        } => {
            let text = option_text.trim();
            let Some(poll) = poll_of(acct, message_id) else {
                return;
            };
            if text.is_empty() || poll.options.iter().any(|o| o.text == text) {
                return;
            }
            let prefix = format!("{},", me.0);
            let used: Vec<u64> = poll
                .options
                .iter()
                .filter_map(|o| o.key.strip_prefix(&prefix)?.parse().ok())
                .collect();
            let Some(idx) = (0..=crate::widget::MAX_OPTION_IDX).find(|i| !used.contains(i)) else {
                return;
            };
            let content = format!(
                "{{\"type\":\"new_option\",\"idx\":{idx},\"option\":{}}}",
                json_str(text)
            );
            (message_id, content)
        }
        UiAction::TodoToggleTask {
            message_id,
            task_key,
        } => {
            if !todo_of(acct, message_id).is_some_and(|t| t.tasks.iter().any(|t| t.key == task_key))
            {
                return;
            }
            let content = format!("{{\"type\":\"strike\",\"key\":{}}}", json_str(&task_key));
            (message_id, content)
        }
        UiAction::TodoAddTask {
            message_id,
            task,
            desc,
        } => {
            let task = task.trim();
            let Some(todo) = todo_of(acct, message_id) else {
                return;
            };
            if task.is_empty() || todo.tasks.iter().any(|t| t.task == task) {
                return;
            }
            let suffix = format!(",{}", me.0);
            let used: Vec<u64> = todo
                .tasks
                .iter()
                .filter_map(|t| t.key.strip_suffix(&suffix)?.parse().ok())
                .collect();
            let Some(idx) = (0u64..).find(|i| !used.contains(i)) else {
                return;
            };
            let content = format!(
                "{{\"type\":\"new_task\",\"key\":{idx},\"task\":{},\"desc\":{},\"completed\":false}}",
                json_str(task),
                json_str(desc.trim())
            );
            (message_id, content)
        }
        _ => return,
    };
    post_widget(acct, content.0, content.1, fx);
}

/// Drops the Account `id` and its messages from every all-Organizations search. When it was the
/// active one, the Account after it takes its place, or the one before it if it was the last in the
/// list. With one Account left, its all-Organizations search becomes an ordinary one.
fn remove_account(state: &mut AppState, id: &AccountId, fx: &mut Vec<Effect>) {
    let Some(index) = state.accounts.iter().position(|a| &a.id == id) else {
        return;
    };
    state.accounts.remove(index);
    for acct in &mut state.accounts {
        let is_active = state.active_account.as_ref() == Some(&acct.id);
        all_orgs::forget_account(acct, id, is_active);
    }
    let was_active = state.active_account.as_ref() == Some(id);
    if was_active {
        state.active_account = state
            .accounts
            .get(index)
            .or(state.accounts.last())
            .map(|a| a.id.clone());
    }
    if let [acct] = &mut state.accounts[..]
        && let Some(ActiveView::AllOrganizationsSearch { query }) = acct.active_view.clone()
    {
        open_view(acct, ActiveView::Search { query }, fx);
    }
}

fn ui_action(state: &mut AppState, action: UiAction, fx: &mut Vec<Effect>) {
    match &action {
        UiAction::SelectAccount(id) => {
            if state.account(id).is_some() {
                state.active_account = Some(id.clone());
            }
            return;
        }
        UiAction::RemoveAccount(id) => return remove_account(state, id, fx),
        UiAction::UploadAvatar { account, path } => {
            if let Some(acct) = state.account_mut(account)
                && begin_avatar_update(acct)
            {
                fx.push(Effect::UploadAvatar {
                    account: account.clone(),
                    path: path.clone(),
                });
            }
            return;
        }
        UiAction::OpenCrossOrgConversation { account, .. } => {
            if state.account(account).is_none() {
                return;
            }
            state.active_account = Some(account.clone());
        }
        _ => {}
    }
    let now = state.now();
    let now_ms = now.ms;
    let one_account = state.accounts.len() == 1;
    let Some(acct) = active_account_mut(state) else {
        return;
    };
    match action {
        UiAction::SelectAccount(_) | UiAction::RemoveAccount(_) | UiAction::UploadAvatar { .. } => {
        }
        UiAction::OpenConversation(conv)
        | UiAction::OpenCrossOrgConversation {
            conversation: conv, ..
        } => open_conversation(acct, conv, fx),
        UiAction::OpenMessage {
            conversation,
            message_id,
            at_message,
        } => open_message(acct, conversation, message_id, at_message, fx),
        UiAction::EditDraft { key, text } => {
            if let DraftKey::Conversation(conv) = &key {
                note_draft_typing(acct, conv.clone(), text.0.trim().is_empty(), now_ms, fx);
            }
            if text.0.is_empty() {
                // Nothing is left to retry.
                if matches!(&acct.refused_draft, Some((refused, _)) if *refused == key) {
                    acct.refused_draft = None;
                }
                acct.drafts.remove(&key);
                fx.push(Effect::ClearDraft {
                    account: acct.id.clone(),
                    key,
                });
            } else {
                acct.drafts.insert(key.clone(), text.clone());
                fx.push(Effect::PersistDraft {
                    account: acct.id.clone(),
                    key,
                    text,
                });
            }
        }
        UiAction::SendDraft(key) => outbox::submit(acct, key, now, fx),
        UiAction::RetrySend(key) => {
            let key = acct
                .refused_draft
                .take()
                .map_or(key, |(refused, _)| refused);
            outbox::submit(acct, key, now, fx);
        }
        UiAction::RetryOutboxEntry(local_id) => outbox::retry(acct, &local_id, now, fx),
        UiAction::CancelOutboxEntry(local_id) => outbox::cancel(acct, &local_id, now, fx),
        UiAction::MarkConversationRead(conv) => {
            acct.keeps_unread_until_view_changes = false;
            let ids = acct.unread.unread_ids(&conv);
            if !ids.is_empty() {
                mark_read_locally(acct, &ids);
                fx.push(Effect::Request {
                    account: acct.id.clone(),
                    request: AccountRequest::MarkFlags {
                        message_ids: ids,
                        op: FlagOp::Add,
                        flag: "read".to_owned(),
                    },
                });
            }
        }
        UiAction::LoadOlderMessages {
            conversation,
            before_id,
        } => {
            if acct.messages.conversation.as_ref() == Some(&conversation)
                && acct.messages.found_oldest()
            {
                return;
            }
            if acct.active_conversation.as_ref() == Some(&conversation) {
                acct.older_asked.insert(before_id);
            }
            fx.push(fetch_history(
                acct,
                conversation,
                HistoryPage::Before(before_id),
            ));
        }
        UiAction::LoadOlderFeed => {
            if acct.active_view != Some(ActiveView::CombinedFeed)
                || acct.connection != ConnectionState::Connected
                || acct.feed_loading
                || acct.feed_loading_older
                || acct.feed_found_oldest
            {
                return;
            }
            let Some(before_id) = acct
                .feed_oldest_id
                .or_else(|| acct.feed_messages.first().map(|m| m.id))
            else {
                return;
            };
            acct.feed_loading_older = true;
            fx.push(fetch_feed(
                acct,
                ActiveView::CombinedFeed,
                Vec::new(),
                Some(before_id),
            ));
        }
        UiAction::JumpToLatest => {
            // The user asked for another place than the linked one.
            acct.linked = None;
            jump_to_latest(acct, fx);
        }
        UiAction::RetryFailedFetches => {
            if acct.connection == ConnectionState::Connected {
                refetch_failed(acct, fx);
            }
        }
        UiAction::SetTopicVisibility {
            channel_id,
            topic,
            policy,
        } => {
            let previous_policy = acct.unread.topic_policy(channel_id, &topic);
            if policy == previous_policy {
                return;
            }
            acct.policy_writes
                .entry((channel_id, topic.to_lowercase()))
                .or_default()
                .begin(previous_policy);
            acct.unread.set_topic_policy(channel_id, &topic, policy);
            persist_sidebar(
                acct,
                SidebarChange::SetTopicPolicy {
                    channel_id,
                    topic: topic.clone(),
                    policy,
                },
                fx,
            );
            fx.push(Effect::Request {
                account: acct.id.clone(),
                request: AccountRequest::UpdateUserTopic {
                    channel_id,
                    topic,
                    policy,
                    previous_policy,
                },
            });
        }
        UiAction::SubscribeChannel(channel_id) => {
            if let Some(name) = channel_to_change(acct, channel_id)
                && require_online(acct, "Offline. Connect to subscribe to Channels.")
            {
                fx.push(Effect::Request {
                    account: acct.id.clone(),
                    request: AccountRequest::SubscribeChannel { channel_id, name },
                });
            }
        }
        UiAction::UnsubscribeChannel(channel_id) => {
            if let Some(name) = channel_to_change(acct, channel_id)
                && require_online(acct, "Offline. Connect to unsubscribe from Channels.")
            {
                fx.push(Effect::Request {
                    account: acct.id.clone(),
                    request: AccountRequest::UnsubscribeChannel { channel_id, name },
                });
            }
        }
        UiAction::SetChannelMuted { channel_id, muted } => {
            let channel = acct.channels.get(&channel_id).filter(|c| c.subscribed);
            let Some(previous_muted) = channel.map(|c| c.muted).filter(|m| *m != muted) else {
                return;
            };
            acct.channel_mute_writes
                .entry(channel_id)
                .or_default()
                .begin(previous_muted);
            set_channel_muted(acct, channel_id, muted, fx);
            fx.push(Effect::Request {
                account: acct.id.clone(),
                request: AccountRequest::SetChannelMuted {
                    channel_id,
                    muted,
                    previous_muted,
                },
            });
        }
        UiAction::SetChannelColor { channel_id, color } => {
            let Some(color) = crate::normalize_hex_color(&color) else {
                return;
            };
            let Some(channel) = acct.channels.get(&channel_id).filter(|c| c.subscribed) else {
                return;
            };
            if channel
                .color
                .as_deref()
                .and_then(crate::normalize_hex_color)
                .as_deref()
                == Some(color.as_str())
            {
                return;
            }
            let previous_color = channel.color.clone();
            acct.channel_color_writes
                .entry(channel_id)
                .or_default()
                .begin(previous_color.clone());
            set_channel_color(acct, channel_id, Some(color.clone()), fx);
            fx.push(Effect::Request {
                account: acct.id.clone(),
                request: AccountRequest::SetChannelColor {
                    channel_id,
                    color,
                    previous_color,
                },
            });
        }
        UiAction::SetNewTopicName { channel_id, topic } => {
            if topic.is_empty() {
                acct.new_topic_names.remove(&channel_id);
            } else {
                acct.new_topic_names.insert(channel_id, topic);
            }
        }
        UiAction::BeginEditMessage(message_id) => {
            if require_online(acct, "Offline. Connect to edit messages.") {
                acct.editing = Some(EditMessageState {
                    message_id,
                    loading: true,
                    loaded: false,
                    saving: false,
                    content: DraftText::default(),
                    error: None,
                });
                fx.push(Effect::Request {
                    account: acct.id.clone(),
                    request: AccountRequest::FetchRawMessage { message_id },
                });
            }
        }
        UiAction::UpdateEditContent(text) => {
            if let Some(edit) = acct.editing.as_mut().filter(|e| e.loaded && !e.saving) {
                edit.content = text;
            }
        }
        UiAction::SaveEditMessage => {
            let online = acct.connection == ConnectionState::Connected;
            let Some(edit) = acct
                .editing
                .as_mut()
                .filter(|e| e.loaded && !e.saving && !e.content.0.trim().is_empty())
            else {
                return;
            };
            if !online {
                edit.error = Some("Offline. Connect to save edits.".to_owned());
                return;
            }
            edit.saving = true;
            edit.error = None;
            fx.push(Effect::Request {
                account: acct.id.clone(),
                request: AccountRequest::EditMessage {
                    message_id: edit.message_id,
                    request: UpdateMessageRequest {
                        content: Some(edit.content.0.clone()),
                        ..Default::default()
                    },
                },
            });
        }
        UiAction::CancelEditMessage => acct.editing = None,
        UiAction::DeleteMessage(message_id) => {
            if matches!(
                acct.write_error,
                Some(WriteError::Delete(_) | WriteError::DeleteFailed(_))
            ) {
                acct.write_error = None;
            }
            if require_online(acct, "Offline. Connect to delete messages.") {
                fx.push(Effect::Request {
                    account: acct.id.clone(),
                    request: AccountRequest::DeleteMessage { message_id },
                });
            }
        }
        UiAction::ToggleReaction {
            message_id,
            emoji_name,
            emoji_code,
            reaction_type,
        } => {
            if !require_online(acct, "Offline. Connect to react to messages.") {
                return;
            }
            let me = acct.user_id;
            let already_reacted = acct.open_message(message_id).is_some_and(|m| {
                m.reactions.iter().any(|r| {
                    r.reaction_type == reaction_type
                        && r.emoji_code == emoji_code
                        && me.is_some_and(|u| r.user_ids.contains(&u))
                })
            });
            fx.push(Effect::Request {
                account: acct.id.clone(),
                request: AccountRequest::ToggleReaction {
                    message_id,
                    add: !already_reacted,
                    request: ReactionRequest {
                        emoji_name,
                        emoji_code: Some(emoji_code),
                        reaction_type: Some(reaction_type),
                    },
                },
            });
        }
        UiAction::DismissWriteError => acct.write_error = None,
        UiAction::ResetAvatar => {
            if acct.has_custom_avatar() && begin_avatar_update(acct) {
                fx.push(Effect::Request {
                    account: acct.id.clone(),
                    request: AccountRequest::ResetAvatar,
                });
            }
        }
        UiAction::SetPresenceEnabled(enabled) => {
            if !acct.presence_disabled
                && enabled != acct.user_presence_enabled
                && begin_own_update(acct.connection, &mut acct.presence_update, enabled)
            {
                fx.push(Effect::Request {
                    account: acct.id.clone(),
                    request: AccountRequest::SetPresenceEnabled { enabled },
                });
            }
        }
        UiAction::SetStatus(mut status) => {
            status.text = status.text.trim().to_owned();
            if status.text.chars().count() <= zapi::MAX_STATUS_TEXT_CHARS
                && begin_own_update(acct.connection, &mut acct.status_update, status.clone())
            {
                fx.push(Effect::Request {
                    account: acct.id.clone(),
                    request: AccountRequest::SetStatus { status },
                });
            }
        }
        UiAction::SearchAllOrganizations(query)
        | UiAction::OpenView(ActiveView::AllOrganizationsSearch { query }) => {
            let view = if one_account {
                ActiveView::Search { query }
            } else {
                ActiveView::AllOrganizationsSearch { query }
            };
            open_view(acct, view, fx);
        }
        UiAction::OpenView(view) => open_view(acct, view, fx),
        UiAction::LoadTopicStarts { channel_id, topics } => {
            topic_starts::want(acct, channel_id, topics, fx);
        }
        UiAction::Search(query) => open_view(acct, ActiveView::Search { query }, fx),
        UiAction::ClearSearch => {
            if let Some(view) = &acct.active_view
                && view.search_query().is_some()
            {
                open_view(acct, ActiveView::Unread, fx);
            }
        }
        UiAction::ToggleStar(id) => {
            if !require_online(acct, "Offline. Connect to star messages.") {
                return;
            }
            let add = !acct.starred_ids.contains(&id);
            acct.star_writes.entry(id).or_default().begin(!add);
            set_star(acct, id, add);
            fx.push(Effect::Request {
                account: acct.id.clone(),
                request: AccountRequest::MarkFlags {
                    message_ids: vec![id],
                    op: if add { FlagOp::Add } else { FlagOp::Remove },
                    flag: "starred".to_owned(),
                },
            });
        }
        UiAction::MarkMessagesRead(ids) => {
            // Raised by scrolling, so there is no error to show. Read marks made offline would
            // hide messages that every other client still counts as unread.
            if acct.connection != ConnectionState::Connected || acct.keeps_unread_until_view_changes
            {
                return;
            }
            let mut ids: Vec<MessageId> = ids
                .into_iter()
                .filter(|id| acct.unread.is_unread(*id))
                .collect();
            ids.sort_unstable();
            ids.dedup();
            if ids.is_empty() {
                return;
            }
            mark_read_locally(acct, &ids);
            fx.push(Effect::Request {
                account: acct.id.clone(),
                request: AccountRequest::MarkFlags {
                    message_ids: ids,
                    op: FlagOp::Add,
                    flag: "read".to_owned(),
                },
            });
        }
        UiAction::MarkUnreadFrom(id) => {
            let Some(conversation) = acct.open_message(id).map(|m| m.conversation.clone()) else {
                return;
            };
            if !require_online(acct, "Offline. Connect to mark messages as unread.") {
                return;
            }
            acct.keeps_unread_until_view_changes = true;
            fx.push(Effect::Request {
                account: acct.id.clone(),
                request: AccountRequest::MarkFlagsForNarrow {
                    message_ids: vec![id],
                    request: FlagsForNarrowRequest {
                        anchor: Anchor::Message(id.0),
                        include_anchor: true,
                        num_before: 0,
                        num_after: 5000,
                        narrow: narrow_for(acct, &conversation),
                        op: FlagOp::Remove,
                        flag: "read".to_owned(),
                    },
                },
            });
        }
        UiAction::CreateReminder {
            message_id,
            deliver_at,
        } => {
            if acct.supports_reminders()
                && require_online(acct, "Offline. Connect to set reminders.")
            {
                fx.push(Effect::Request {
                    account: acct.id.clone(),
                    request: AccountRequest::CreateReminder {
                        message_id,
                        deliver_at,
                    },
                });
            }
        }
        UiAction::DismissReminderNotice => acct.reminder_set_for = None,
        UiAction::ScheduleDraft { key, deliver_at } => {
            if acct.pending_schedules.contains_key(&key) {
                return;
            }
            let content = acct
                .drafts
                .get(&key)
                .map(|d| d.0.trim().to_owned())
                .unwrap_or_default();
            if content.is_empty() {
                return;
            }
            if !require_online(acct, "Offline. Connect to schedule messages.") {
                return;
            }
            let conv = match &key {
                DraftKey::Conversation(conv) => conv.clone(),
                DraftKey::NewTopic { channel_id } => {
                    let topic = acct
                        .new_topic_names
                        .get(channel_id)
                        .map(|t| t.trim())
                        .unwrap_or_default();
                    if topic.is_empty() && acct.feature_level < 334 {
                        acct.write_error =
                            Some(WriteError::Other("Enter a topic name first.".to_owned()));
                        return;
                    }
                    let topic = acct
                        .listed_topic(*channel_id, topic)
                        .map_or(topic, |t| t.name.as_str());
                    ConversationKey::channel_topic(*channel_id, topic)
                }
            };
            let Some(to) = destination(acct, &conv) else {
                return;
            };
            acct.pending_schedules.insert(key.clone(), content.clone());
            let request = SendMessageRequest {
                to,
                content,
                queue_id: None,
                local_id: None,
                read_by_sender: None,
                idempotency_key: None,
            };
            fx.push(Effect::Request {
                account: acct.id.clone(),
                request: AccountRequest::CreateScheduledMessage {
                    draft_key: key,
                    request,
                    deliver_at,
                },
            });
        }
        UiAction::DismissScheduledNotice => acct.scheduled_set_for = None,
        UiAction::MarkChannelRead(channel) => {
            if !require_online(acct, "Offline. Connect to mark channels as read.") {
                return;
            }
            let ids = acct.unread.channel_all_unread_ids(channel);
            mark_read_locally(acct, &ids);
            // Limited to unread messages, as Zulip's web client does, so one batch from the
            // oldest unread covers the Channel unless it has over `num_after` of them.
            fx.push(Effect::Request {
                account: acct.id.clone(),
                request: AccountRequest::MarkFlagsForNarrow {
                    message_ids: ids,
                    request: FlagsForNarrowRequest {
                        anchor: Anchor::Oldest,
                        include_anchor: true,
                        num_before: 0,
                        num_after: 5000,
                        narrow: vec![NarrowTerm::channel(channel.0), NarrowTerm::is("unread")],
                        op: FlagOp::Add,
                        flag: "read".to_owned(),
                    },
                },
            });
        }
        UiAction::MarkConversationUnread(conversation) => {
            if !matches!(conversation, ConversationKey::DirectMessage(_)) {
                return;
            }
            let Some(last_id) = acct
                .dm_conversations
                .iter()
                .find(|dm| dm.key == conversation)
                .map(|dm| dm.max_message_id)
                .filter(|id| id.0 > 0)
            else {
                return;
            };
            if !require_online(acct, "Offline. Connect to mark messages as unread.") {
                return;
            }
            if acct.active_conversation.as_ref() == Some(&conversation) {
                acct.keeps_unread_until_view_changes = true;
            }
            fx.push(Effect::Request {
                account: acct.id.clone(),
                request: AccountRequest::MarkFlagsForNarrow {
                    message_ids: vec![last_id],
                    request: FlagsForNarrowRequest {
                        anchor: Anchor::Message(last_id.0),
                        include_anchor: true,
                        num_before: 0,
                        num_after: 5000,
                        narrow: narrow_for(acct, &conversation),
                        op: FlagOp::Remove,
                        flag: "read".to_owned(),
                    },
                },
            });
        }
        UiAction::SetDmPinned {
            conversation,
            pinned,
        } => {
            if matches!(conversation, ConversationKey::DirectMessage(_))
                && acct.dm_inbox_flags.set_pinned(conversation, pinned)
            {
                fx.push(Effect::PersistDmInboxFlags {
                    account: acct.id.clone(),
                    flags: acct.dm_inbox_flags.clone(),
                });
            }
        }
        UiAction::SetDmArchived {
            conversation,
            archived,
        } => {
            if matches!(conversation, ConversationKey::DirectMessage(_))
                && acct.dm_inbox_flags.set_archived(conversation, archived)
            {
                fx.push(Effect::PersistDmInboxFlags {
                    account: acct.id.clone(),
                    flags: acct.dm_inbox_flags.clone(),
                });
            }
        }
        UiAction::SetDmMuted {
            conversation,
            muted,
        } => {
            if matches!(conversation, ConversationKey::DirectMessage(_))
                && acct.dm_inbox_flags.set_muted(conversation, muted)
            {
                fx.push(Effect::PersistDmInboxFlags {
                    account: acct.id.clone(),
                    flags: acct.dm_inbox_flags.clone(),
                });
            }
        }
        UiAction::SetAutoMarkRead(enabled) => {
            acct.auto_mark_read = enabled;
            fx.push(Effect::PersistAutoMarkRead {
                account: acct.id.clone(),
                enabled,
            });
        }
        action @ (UiAction::PollVote { .. }
        | UiAction::PollAddOption { .. }
        | UiAction::TodoToggleTask { .. }
        | UiAction::TodoAddTask { .. }) => widget_action(acct, action, fx),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MESSAGE_WINDOW_CAPACITY;
    use crate::SendState;

    fn tick_at(now_ms: u64) -> ModelInput {
        ModelInput::Tick {
            now_ms,
            unix_secs: 0,
        }
    }

    fn app() -> (AppState, AccountId) {
        let id = AccountId("acct-1".to_owned());
        let mut acct = AccountState::new(id.clone(), "https://chat.zune.test");
        acct.user_id = Some(UserId(1));
        acct.connection = ConnectionState::Connected;
        let state = AppState {
            accounts: vec![acct],
            active_account: Some(id.clone()),
            now_ms: 0,
            unix_secs: 0,
        };
        (state, id)
    }

    fn message_event(id: i64, flags: &[&str]) -> Result<ZulipEventEnvelope, serde_json::Error> {
        let flags: Vec<String> = flags.iter().map(|f| (*f).to_owned()).collect();
        serde_json::from_value(serde_json::json!({
            "id": id,
            "type": "message",
            "flags": flags,
            "message": {
                "id": 100 + id, "sender_id": 2, "sender_full_name": "Two", "sender_email": "",
                "type": "stream", "stream_id": 9, "subject": "release",
                "display_recipient": "general", "content": "<p>hi</p>", "timestamp": 1
            }
        }))
    }

    /// A Channel created again under the same ID must not inherit the old one's mute changes.
    #[test]
    fn deleting_a_channel_forgets_its_mute_changes_in_flight() -> Result<(), serde_json::Error> {
        let (mut state, id) = app();
        let event = |id: i64, event: serde_json::Value| {
            let mut event = event;
            event["id"] = id.into();
            serde_json::from_value::<ZulipEventEnvelope>(event)
        };
        let added = event(
            1,
            serde_json::json!({
                "type": "subscription", "op": "add",
                "subscriptions": [{"stream_id": 9, "name": "design"}]
            }),
        )?;
        reduce(&mut state, ModelInput::Server(id.clone(), added));
        reduce(
            &mut state,
            ModelInput::Ui(UiAction::SetChannelMuted {
                channel_id: ChannelId(9),
                muted: true,
            }),
        );
        let in_flight = |state: &AppState| {
            state
                .account(&id)
                .map(|a| a.channel_mute_writes.keys().copied().collect::<Vec<_>>())
        };
        assert_eq!(in_flight(&state), Some(vec![ChannelId(9)]));
        let deleted = event(
            2,
            serde_json::json!({
                "type": "stream", "op": "delete",
                "streams": [{"stream_id": 9, "name": "design"}], "stream_ids": [9]
            }),
        )?;
        reduce(&mut state, ModelInput::Server(id.clone(), deleted));
        assert_eq!(in_flight(&state), Some(Vec::new()));
        Ok(())
    }

    /// Three Accounts, `a` with one unread message, `b` with two, and `c` with none.
    fn three_accounts(active: &str) -> Result<AppState, serde_json::Error> {
        let mut state = AppState::default();
        for (name, unread) in [("a", 1), ("b", 2), ("c", 0)] {
            let id = AccountId(name.to_owned());
            state
                .accounts
                .push(AccountState::new(id.clone(), "https://chat.zune.test"));
            for n in 1..=unread {
                reduce(
                    &mut state,
                    ModelInput::Server(id.clone(), message_event(n, &[])?),
                );
            }
        }
        state.active_account = Some(AccountId(active.to_owned()));
        assert_eq!(state.total_unread(), 3);
        Ok(state)
    }

    fn remove(state: &mut AppState, id: &str) -> Vec<Effect> {
        let action = UiAction::RemoveAccount(AccountId(id.to_owned()));
        reduce(state, ModelInput::Ui(action))
    }

    /// The Accounts left, and the active one.
    fn left(state: &AppState) -> (Vec<&str>, Option<&str>) {
        (
            state.accounts.iter().map(|a| a.id.as_str()).collect(),
            state.active_account.as_ref().map(AccountId::as_str),
        )
    }

    #[test]
    fn removing_the_active_account_opens_the_next_one() -> Result<(), serde_json::Error> {
        let mut state = three_accounts("b")?;
        assert_eq!(remove(&mut state, "b"), [Effect::SetTrayBadge { count: 1 }]);
        assert_eq!(left(&state), (vec!["a", "c"], Some("c")));
        // Nothing comes after `c`, and it had no unread messages.
        assert_eq!(remove(&mut state, "c"), [Effect::SetTrayBadge { count: 1 }]);
        assert_eq!(left(&state), (vec!["a"], Some("a")));
        Ok(())
    }

    #[test]
    fn removing_another_account_keeps_the_active_one() -> Result<(), serde_json::Error> {
        let mut state = three_accounts("b")?;
        assert_eq!(remove(&mut state, "a"), [Effect::SetTrayBadge { count: 2 }]);
        assert_eq!(left(&state), (vec!["b", "c"], Some("b")));

        // An Account that is not there, such as one removed a moment ago.
        let before = state.clone();
        assert!(remove(&mut state, "a").is_empty());
        assert_eq!(state, before);
        Ok(())
    }

    #[test]
    fn removing_the_last_account_leaves_none_active() -> Result<(), serde_json::Error> {
        let (mut state, id) = app();
        reduce(
            &mut state,
            ModelInput::Server(id.clone(), message_event(1, &[])?),
        );
        let fx = remove(&mut state, id.as_str());
        assert_eq!(fx, [Effect::SetTrayBadge { count: 0 }]);
        assert_eq!(left(&state), (vec![], None));
        // What its supervisor still reports changes nothing.
        let late = ModelInput::Server(id, message_event(2, &[])?);
        assert!(reduce(&mut state, late).is_empty());
        assert_eq!(left(&state), (vec![], None));
        Ok(())
    }

    #[test]
    fn remove_account_debug_names_the_account_only() {
        let action = UiAction::RemoveAccount(AccountId("acct-1".to_owned()));
        assert_eq!(
            format!("{action:?}"),
            "RemoveAccount(AccountId(\"acct-1\"))"
        );
    }

    #[test]
    fn message_event_counts_unread_and_updates_badge() -> Result<(), serde_json::Error> {
        let (mut state, id) = app();
        let fx = reduce(
            &mut state,
            ModelInput::Server(id.clone(), message_event(1, &[])?),
        );
        assert_eq!(state.total_unread(), 1);
        assert!(fx.contains(&Effect::SetTrayBadge { count: 1 }));
        assert!(
            fx.iter()
                .any(|e| matches!(e, Effect::PersistMessages { .. }))
        );

        let conv = ConversationKey::channel_topic(ChannelId(9), "release");
        let fx = reduce(
            &mut state,
            ModelInput::Ui(UiAction::MarkConversationRead(conv)),
        );
        assert_eq!(state.total_unread(), 0);
        assert!(fx.iter().any(|e| matches!(
            e,
            Effect::Request {
                request: AccountRequest::MarkFlags {
                    op: FlagOp::Add,
                    ..
                },
                ..
            }
        )));
        Ok(())
    }

    #[test]
    fn open_conversation_fetches_history_and_fills_window() -> Result<(), serde_json::Error> {
        let (mut state, id) = app();
        let conv = ConversationKey::channel_topic(ChannelId(9), "release");
        let fx = reduce(
            &mut state,
            ModelInput::Ui(UiAction::OpenConversation(conv.clone())),
        );
        assert!(matches!(
            &fx[0],
            Effect::Request {
                request: AccountRequest::FetchHistory { query, .. },
                ..
            } if query.narrow.len() == 2
        ));
        reduce(
            &mut state,
            ModelInput::Server(id.clone(), message_event(2, &["read"])?),
        );
        let acct = state.active().map(|a| a.messages.len());
        assert_eq!(acct, Some(1));
        assert_eq!(state.total_unread(), 0);
        Ok(())
    }

    #[test]
    fn every_way_of_opening_a_conversation_reports_it() {
        let conv = ConversationKey::channel_topic(ChannelId(9), "release");
        let dm = ConversationKey::DirectMessage(vec![UserId(1), UserId(2)]);
        let new_topic = DraftKey::NewTopic {
            channel_id: ChannelId(9),
        };
        let opens = |action: UiAction, opened: &ConversationKey| {
            let (mut state, id) = app();
            if let UiAction::SendDraft(key) = &action {
                for typed in [
                    UiAction::SetNewTopicName {
                        channel_id: ChannelId(9),
                        topic: "launch".to_owned(),
                    },
                    UiAction::EditDraft {
                        key: key.clone(),
                        text: DraftText("first".to_owned()),
                    },
                ] {
                    reduce(&mut state, ModelInput::Ui(typed));
                }
            }
            let fx = reduce(&mut state, ModelInput::Ui(action));
            let reported: Vec<_> = fx
                .iter()
                .filter_map(|e| match e {
                    Effect::OpenedConversation {
                        account,
                        conversation,
                    } if *account == id => Some(conversation.clone()),
                    _ => None,
                })
                .collect();
            assert_eq!(reported, std::slice::from_ref(opened));
            assert_eq!(acct(&state).active_conversation.as_ref(), Some(opened));
        };
        opens(UiAction::OpenConversation(conv.clone()), &conv);
        opens(
            UiAction::OpenView(ActiveView::Conversation(conv.clone())),
            &conv,
        );
        let inbox = ActiveView::Inbox {
            selected: Some(dm.clone()),
        };
        opens(UiAction::OpenView(inbox), &dm);
        let launch = ConversationKey::channel_topic(ChannelId(9), "launch");
        opens(UiAction::SendDraft(new_topic), &launch);

        let (mut state, _) = app();
        let fx = reduce(
            &mut state,
            ModelInput::Ui(UiAction::OpenView(ActiveView::Starred)),
        );
        let none = !fx
            .iter()
            .any(|e| matches!(e, Effect::OpenedConversation { .. }));
        assert!(none, "a view without a Conversation opens none");
    }

    const REGISTER: &str = include_str!("../../../fixtures/zulip-13.5/register.json");

    fn fixture_register(
        edit: impl FnOnce(&mut serde_json::Value),
    ) -> Result<Box<RegisterResponse>, serde_json::Error> {
        let mut raw: serde_json::Value = serde_json::from_str(REGISTER)?;
        edit(&mut raw);
        Ok(Box::new(serde_json::from_value(raw)?))
    }

    fn dm_keys(state: &AppState) -> Vec<(Vec<u64>, u64)> {
        state
            .active()
            .map(|a| {
                a.dm_conversations
                    .iter()
                    .map(|d| {
                        let ConversationKey::DirectMessage(users) = &d.key else {
                            return (Vec::new(), d.max_message_id.0);
                        };
                        (users.iter().map(|u| u.0).collect(), d.max_message_id.0)
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn register_fills_dm_list_from_recent_conversations_and_unreads()
    -> Result<(), serde_json::Error> {
        let (mut state, id) = app();
        // The fixture user is 9; unread DMs come from users 7 (msg 14) and 8 (msgs 26, 27).
        let register = fixture_register(|raw| {
            raw["recent_private_conversations"] = serde_json::json!([
                {"user_ids": [8], "max_message_id": 30},
                {"user_ids": [], "max_message_id": 12},
                {"user_ids": [7, 8], "max_message_id": 40},
            ]);
        })?;
        reduce(
            &mut state,
            ModelInput::QueueReset(QueueReset {
                account: id.clone(),
                register,
                planned_replacement: false,
            }),
        );
        assert_eq!(
            dm_keys(&state),
            vec![
                (vec![7, 8, 9], 40),
                (vec![8, 9], 30),
                // From unread_msgs: not in the recent list.
                (vec![7, 9], 14),
                // Self-DM.
                (vec![9], 12),
            ]
        );

        let (mut state, id) = app();
        let register = fixture_register(|_| {})?;
        assert!(register.recent_private_conversations.is_none());
        reduce(
            &mut state,
            ModelInput::QueueReset(QueueReset {
                account: id.clone(),
                register,
                planned_replacement: false,
            }),
        );
        assert_eq!(dm_keys(&state), vec![(vec![8, 9], 27), (vec![7, 9], 14)]);

        // A live DM moves its Conversation to the top.
        let event: ZulipEventEnvelope = serde_json::from_value(serde_json::json!({
            "id": 5, "type": "message", "flags": ["read"],
            "message": {
                "id": 50, "sender_id": 7, "type": "private", "content": "<p>x</p>",
                "timestamp": 1, "display_recipient": [{"id": 7}, {"id": 9}]
            }
        }))?;
        reduce(&mut state, ModelInput::Server(id, event));
        assert_eq!(dm_keys(&state), vec![(vec![7, 9], 50), (vec![8, 9], 27)]);
        Ok(())
    }

    #[test]
    fn queue_reset_fetches_topics_for_every_subscribed_channel() -> Result<(), serde_json::Error> {
        for (level, allow) in [(517u32, true), (334, true), (333, false), (277, false)] {
            let (mut state, id) = app();
            let register = fixture_register(|raw| raw["zulip_feature_level"] = level.into())?;
            let fx = reduce(
                &mut state,
                ModelInput::QueueReset(QueueReset {
                    account: id.clone(),
                    register,
                    planned_replacement: false,
                }),
            );
            let fetched: Vec<(u64, bool)> = fx
                .iter()
                .filter_map(|e| match e {
                    Effect::Request {
                        account,
                        request:
                            AccountRequest::FetchChannelTopics {
                                channel_id,
                                allow_empty_topic_name,
                            },
                    } if *account == id => Some((channel_id.0, *allow_empty_topic_name)),
                    _ => None,
                })
                .collect();
            assert_eq!(
                fetched,
                vec![(1, allow), (2, allow), (3, allow), (4, allow)],
                "feature level {level}"
            );
        }
        Ok(())
    }

    #[test]
    fn topics_loaded_replaces_the_channel_list_newest_first() {
        let (mut state, id) = app();
        let topic = |name: &str, max: u64| TopicSummary {
            name: name.to_owned(),
            max_message_id: MessageId(max),
        };
        reduce(
            &mut state,
            ModelInput::Response {
                account: id,
                response: AccountResponse::TopicsLoaded {
                    channel_id: ChannelId(4),
                    topics: vec![topic("a", 3), topic("b", 9), topic("c", 5)],
                },
            },
        );
        let names: Vec<String> = state
            .active()
            .and_then(|a| a.topics.get(&ChannelId(4)))
            .map(|t| t.iter().map(|t| t.name.clone()).collect())
            .unwrap_or_default();
        assert_eq!(names, ["b", "c", "a"]);
    }

    #[test]
    fn load_older_messages_fetches_the_page_before_the_anchor() {
        let (mut state, _) = app();
        if let Some(acct) = state.accounts.first_mut() {
            acct.feature_level = 517;
        }
        let conv = ConversationKey::direct_message([UserId(1), UserId(5)]);
        let fx = reduce(
            &mut state,
            ModelInput::Ui(UiAction::LoadOlderMessages {
                conversation: conv.clone(),
                before_id: MessageId(120),
            }),
        );
        let [
            Effect::Request {
                request:
                    AccountRequest::FetchHistory {
                        conversation,
                        query,
                    },
                ..
            },
        ] = fx.as_slice()
        else {
            panic!("expected one FetchHistory, got {fx:?}");
        };
        assert_eq!(conversation, &conv);
        assert_eq!(query.anchor, Anchor::Message(120));
        assert!(!query.include_anchor);
        assert_eq!(query.num_before, 50);
        assert_eq!(query.num_after, 0);
        assert_eq!(query.narrow, vec![NarrowTerm::dm(&[5])]);
        assert!(query.allow_empty_topic_name);
    }

    fn view(id: u64, conv: &ConversationKey, html: &str) -> MessageView {
        MessageView {
            id: MessageId(id),
            sender_id: UserId(2),
            sender_name: "Two".to_owned(),
            timestamp: 1,
            conversation: conv.clone(),
            body: std::sync::Arc::new(zrender::parse_zulip_html(html, "https://chat.zune.test")),
            flags: Vec::new(),
            widget: None,
            last_edit_timestamp: None,
            reactions: Vec::new(),
            submessages: Vec::new(),
        }
    }

    #[test]
    fn cached_messages_fill_the_window_without_clobbering_live_ones()
    -> Result<(), serde_json::Error> {
        let (mut state, id) = app();
        let conv = ConversationKey::channel_topic(ChannelId(9), "release");
        reduce(
            &mut state,
            ModelInput::Ui(UiAction::OpenConversation(conv.clone())),
        );
        // Live event for message 102 arrives before the cache read finishes.
        reduce(
            &mut state,
            ModelInput::Server(id.clone(), message_event(2, &["read"])?),
        );
        let live = state
            .active()
            .and_then(|a| a.messages.iter().find(|m| m.id == MessageId(102)).cloned());
        let stale = view(102, &conv, "<p>stale</p>");
        assert_ne!(live.as_ref(), Some(&stale));
        let other = ConversationKey::channel_topic(ChannelId(9), "other");
        reduce(
            &mut state,
            ModelInput::CachedMessagesLoaded(CachedMessagesLoaded {
                account: id,
                conversation: conv.clone(),
                messages: vec![
                    view(90, &conv, "<p>old</p>"),
                    stale,
                    view(95, &conv, "<p>older</p>"),
                    view(500, &other, "<p>elsewhere</p>"),
                ],
                found_oldest: false,
            }),
        );
        let acct = state.active();
        let ids: Vec<u64> = acct
            .map(|a| a.messages.iter().map(|m| m.id.0).collect())
            .unwrap_or_default();
        assert_eq!(ids, [90, 95, 102]);
        let kept = acct.and_then(|a| a.messages.iter().find(|m| m.id == MessageId(102)).cloned());
        assert_eq!(kept, live);
        let max = acct
            .and_then(|a| a.topics.get(&ChannelId(9)))
            .and_then(|t| t.iter().find(|t| t.name == "release"))
            .map(|t| t.max_message_id);
        assert_eq!(max, Some(MessageId(102)));
        Ok(())
    }

    #[test]
    fn cached_messages_for_another_conversation_only_update_the_lists() {
        let (mut state, id) = app();
        let open = ConversationKey::channel_topic(ChannelId(9), "release");
        reduce(&mut state, ModelInput::Ui(UiAction::OpenConversation(open)));
        let dm = ConversationKey::direct_message([UserId(1), UserId(3)]);
        reduce(
            &mut state,
            ModelInput::CachedMessagesLoaded(CachedMessagesLoaded {
                account: id,
                conversation: dm.clone(),
                messages: vec![view(70, &dm, "<p>a</p>"), view(71, &dm, "<p>b</p>")],
                found_oldest: false,
            }),
        );
        let acct = state.active();
        assert_eq!(acct.map(|a| a.messages.len()), Some(0));
        assert_eq!(
            acct.map(|a| a.dm_conversations.clone()),
            Some(vec![crate::DmSummary {
                preview: None,
                key: dm,
                max_message_id: MessageId(71)
            }])
        );
    }

    #[test]
    fn history_loaded_records_topic_max_id() -> Result<(), serde_json::Error> {
        let (mut state, id) = app();
        let conv = ConversationKey::channel_topic(ChannelId(9), "release");
        reduce(
            &mut state,
            ModelInput::Ui(UiAction::OpenConversation(conv.clone())),
        );
        let msg = |mid: u64| -> Result<MessageDto, serde_json::Error> {
            serde_json::from_value(serde_json::json!({
                "id": mid, "sender_id": 2, "type": "stream", "stream_id": 9,
                "subject": "release", "display_recipient": "general",
                "content": "<p>x</p>", "timestamp": 1
            }))
        };
        let fx = reduce(
            &mut state,
            ModelInput::Response {
                account: id.clone(),
                response: AccountResponse::HistoryLoaded {
                    conversation: conv.clone(),
                    messages: vec![msg(10)?, msg(31)?, msg(20)?],
                    before_id: None,
                    found_oldest: false,
                    found_newest: true,
                },
            },
        );
        // The first newest page after opening the Conversation finishes its resync.
        assert!(fx.iter().any(|e| matches!(
            e,
            Effect::ReconcileCachedMessages { messages, keep_live_ids, .. }
                if messages.len() == 3 && keep_live_ids.is_empty()
        )));
        // Older pages are only persisted.
        let fx = reduce(
            &mut state,
            ModelInput::Response {
                account: id,
                response: AccountResponse::HistoryLoaded {
                    conversation: conv,
                    messages: vec![msg(5)?],
                    before_id: None,
                    found_oldest: true,
                    found_newest: false,
                },
            },
        );
        assert!(
            fx.iter().any(
                |e| matches!(e, Effect::PersistMessages { messages, .. } if messages.len() == 1)
            )
        );
        assert_eq!(state.active().map(|a| a.messages.len()), Some(4));
        let max = state
            .active()
            .and_then(|a| a.topics.get(&ChannelId(9)))
            .and_then(|t| t.first())
            .map(|t| t.max_message_id);
        assert_eq!(max, Some(MessageId(31)));
        Ok(())
    }

    #[test]
    fn connection_changed_updates_the_account() {
        let (mut state, id) = app();
        let backoff = ConnectionState::Backoff {
            attempt: 2,
            retry_in_ms: 1500,
        };
        let fx = reduce(
            &mut state,
            ModelInput::ConnectionChanged(ConnectionChanged {
                account: id,
                state: backoff,
            }),
        );
        assert!(fx.is_empty());
        assert_eq!(state.active().map(|a| a.connection), Some(backoff));
    }

    #[test]
    fn message_view_carries_a_redacted_widget() -> Result<(), serde_json::Error> {
        let dto: MessageDto = serde_json::from_value(serde_json::json!({
            "id": 22, "sender_id": 8, "type": "stream", "stream_id": 4,
            "subject": "rich-content", "display_recipient": "zune-fixtures",
            "content": "", "timestamp": 1,
            "submessages": [{
                "id": 1, "message_id": 22, "sender_id": 8, "msg_type": "widget",
                "content": "{\"widget_type\": \"poll\", \"extra_data\": {\"question\": \"Secret question\", \"options\": [\"Hidden option\"]}}"
            }]
        }))?;
        let view = MessageView::from_dto(&dto, "https://chat.zune.test");
        assert!(matches!(
            view.as_ref().and_then(|v| v.widget.as_ref()),
            Some(crate::WidgetView::Poll(p)) if p.options.len() == 1
        ));
        let shown = format!("{view:?}");
        assert!(shown.contains("has_widget: true"));
        assert!(!shown.contains("Secret question"));
        assert!(!shown.contains("Hidden option"));
        Ok(())
    }

    fn server(state: &mut AppState, id: &AccountId, event: serde_json::Value) -> Vec<Effect> {
        let envelope: ZulipEventEnvelope = match serde_json::from_value(event) {
            Ok(e) => e,
            Err(err) => panic!("event fixture does not parse: {err}"),
        };
        reduce(state, ModelInput::Server(id.clone(), envelope))
    }

    fn channel_msg(mid: u64, topic: &str) -> serde_json::Value {
        serde_json::json!({
            "id": mid, "sender_id": 2, "sender_full_name": "Two", "type": "stream",
            "stream_id": 9, "subject": topic, "display_recipient": "general",
            "content": format!("<p>m{mid}</p>"), "timestamp": 1
        })
    }

    fn history(
        id: &AccountId,
        conv: &ConversationKey,
        messages: Vec<serde_json::Value>,
    ) -> Result<ModelInput, serde_json::Error> {
        Ok(ModelInput::Response {
            account: id.clone(),
            response: AccountResponse::HistoryLoaded {
                conversation: conv.clone(),
                messages: messages
                    .into_iter()
                    .map(serde_json::from_value)
                    .collect::<Result<_, _>>()?,
                before_id: None,
                found_oldest: true,
                found_newest: true,
            },
        })
    }

    fn window(state: &AppState) -> Vec<MessageView> {
        state
            .active()
            .map(|a| a.messages.iter().cloned().collect())
            .unwrap_or_default()
    }

    fn subscribe_general(state: &mut AppState) {
        if let Some(acct) = state.accounts.first_mut() {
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
        }
    }

    #[test]
    fn resync_keeps_live_messages_and_drops_deleted_ones() -> Result<(), serde_json::Error> {
        let (mut state, id) = app();
        let conv = ConversationKey::channel_topic(ChannelId(9), "release");
        reduce(
            &mut state,
            ModelInput::Ui(UiAction::OpenConversation(conv.clone())),
        );
        reduce(
            &mut state,
            history(
                &id,
                &conv,
                vec![channel_msg(1, "release"), channel_msg(2, "release")],
            )?,
        );
        let register = fixture_register(|_| {})?;
        reduce(
            &mut state,
            ModelInput::QueueReset(QueueReset {
                account: id.clone(),
                register,
                planned_replacement: false,
            }),
        );
        // The old messages stay visible while the resync is pending.
        assert_eq!(window(&state).len(), 2);
        assert!(
            state
                .active()
                .is_some_and(|a| a.messages.is_awaiting_resync())
        );
        // A live message and a live delete arrive before the stale history page.
        server(
            &mut state,
            &id,
            serde_json::json!({"id": 10, "type": "message", "flags": ["read"],
                               "message": channel_msg(5, "release")}),
        );
        server(
            &mut state,
            &id,
            serde_json::json!({"id": 11, "type": "delete_message", "message_ids": [2],
                               "message_type": "stream", "stream_id": 9, "topic": "release"}),
        );
        let fx = reduce(
            &mut state,
            history(
                &id,
                &conv,
                vec![channel_msg(1, "release"), channel_msg(2, "release")],
            )?,
        );
        let ids: Vec<u64> = window(&state).iter().map(|m| m.id.0).collect();
        assert_eq!(ids, [1, 5]);
        assert!(fx.iter().any(|e| matches!(
            e,
            Effect::ReconcileCachedMessages { messages, keep_live_ids, .. }
                if messages.len() == 1 && keep_live_ids == &[MessageId(5)]
        )));
        assert!(
            state
                .active()
                .is_some_and(|a| !a.messages.is_awaiting_resync())
        );
        Ok(())
    }

    #[test]
    fn cached_messages_do_not_resurrect_messages_deleted_or_moved_during_resync()
    -> Result<(), serde_json::Error> {
        let (mut state, id) = app();
        let conv = ConversationKey::channel_topic(ChannelId(9), "release");
        reduce(
            &mut state,
            ModelInput::Ui(UiAction::OpenConversation(conv.clone())),
        );
        assert!(
            state
                .active()
                .is_some_and(|a| a.messages.is_awaiting_resync())
        );
        server(
            &mut state,
            &id,
            serde_json::json!({
                "id": 1, "type": "delete_message", "message_ids": [10],
                "message_type": "stream", "stream_id": 9, "topic": "release"
            }),
        );
        server(
            &mut state,
            &id,
            serde_json::json!({
                "id": 2, "type": "update_message", "message_id": 11, "message_ids": [11],
                "stream_id": 9, "orig_subject": "release", "subject": "other"
            }),
        );
        let cached: Vec<MessageView> = [10, 11, 12]
            .into_iter()
            .filter_map(|mid| {
                let dto: MessageDto = serde_json::from_value(channel_msg(mid, "release")).ok()?;
                MessageView::from_dto(&dto, "https://chat.zune.test/")
            })
            .collect();
        reduce(
            &mut state,
            ModelInput::CachedMessagesLoaded(CachedMessagesLoaded {
                account: id,
                conversation: conv,
                messages: cached,
                found_oldest: true,
            }),
        );
        let ids: Vec<u64> = window(&state).iter().map(|m| m.id.0).collect();
        assert_eq!(ids, [12]);
        assert!(
            state.active().is_some_and(|a| !a.messages.found_oldest()),
            "deleted message 10 must not flip found_oldest true"
        );
        Ok(())
    }

    #[test]
    fn reactions_and_submessages_update_the_open_window() -> Result<(), serde_json::Error> {
        let (mut state, id) = app();
        let conv = ConversationKey::channel_topic(ChannelId(9), "release");
        reduce(
            &mut state,
            ModelInput::Ui(UiAction::OpenConversation(conv.clone())),
        );
        reduce(
            &mut state,
            history(&id, &conv, vec![channel_msg(1, "release")])?,
        );
        let reaction = |op: &str, user: u64, code: &str| {
            serde_json::json!({"id": 1, "type": "reaction", "op": op, "message_id": 1,
                "user_id": user, "emoji_name": format!("e{code}"), "emoji_code": code,
                "reaction_type": "unicode_emoji"})
        };
        for event in [
            reaction("add", 5, "1f44d"),
            reaction("add", 3, "1f44d"),
            reaction("add", 3, "1f44d"),
            reaction("add", 4, "1f389"),
        ] {
            server(&mut state, &id, event);
        }
        let fx = server(&mut state, &id, reaction("remove", 4, "1f389"));
        assert!(fx.iter().any(|e| matches!(
            e,
            Effect::UpdateReactionLocal {
                add: false,
                message_id: MessageId(1),
                ..
            }
        )));
        let view = window(&state).remove(0);
        assert_eq!(view.reactions.len(), 1);
        assert_eq!(view.reactions[0].emoji_code, "1f44d");
        assert_eq!(view.reactions[0].user_ids, [UserId(3), UserId(5)]);

        let sub = |sid: u64, content: &str| {
            serde_json::json!({"id": 2, "type": "submessage", "message_id": 1, "sender_id": 2,
                "submessage_id": sid, "msg_type": "widget", "content": content})
        };
        server(
            &mut state,
            &id,
            sub(4, r#"{"type":"vote","key":"canned,0","vote":1}"#),
        );
        server(
            &mut state,
            &id,
            sub(
                3,
                r#"{"widget_type":"poll","extra_data":{"question":"Q","options":["a"]}}"#,
            ),
        );
        let fx = server(
            &mut state,
            &id,
            sub(4, r#"{"type":"vote","key":"canned,0","vote":1}"#),
        );
        assert!(
            fx.iter()
                .any(|e| matches!(e, Effect::AppendSubmessageLocal { .. }))
        );
        let view = window(&state).remove(0);
        assert_eq!(
            view.submessages.iter().map(|s| s.id).collect::<Vec<_>>(),
            [3, 4]
        );
        assert!(matches!(
            &view.widget,
            Some(crate::WidgetView::Poll(p)) if p.options[0].voter_ids == [UserId(2)]
        ));
        Ok(())
    }

    #[test]
    fn content_edits_keep_the_edit_time_on_rendering_only_updates() -> Result<(), serde_json::Error>
    {
        let (mut state, id) = app();
        let conv = ConversationKey::channel_topic(ChannelId(9), "release");
        reduce(
            &mut state,
            ModelInput::Ui(UiAction::OpenConversation(conv.clone())),
        );
        reduce(
            &mut state,
            history(&id, &conv, vec![channel_msg(1, "release")])?,
        );
        let edit = |html: &str, ts: i64, rendering_only: bool| {
            serde_json::json!({"id": 3, "type": "update_message", "message_id": 1,
                "message_ids": [1], "rendered_content": html, "edit_timestamp": ts,
                "rendering_only": rendering_only, "stream_id": 9})
        };
        let fx = server(&mut state, &id, edit("<p>new words</p>", 50, false));
        assert!(fx.iter().any(|e| matches!(
            e,
            Effect::UpdateMessageLocal { update, .. }
                if update.plain_text == "new words" && update.last_edit_timestamp == Some(50)
        )));
        server(&mut state, &id, edit("<p>re-rendered</p>", 90, true));
        let view = window(&state).remove(0);
        assert_eq!(view.last_edit_timestamp, Some(50));
        assert_eq!(view.body.plain_text(), "re-rendered");
        Ok(())
    }

    #[test]
    fn topic_move_carries_unread_mentions_and_refreshes_topics() -> Result<(), serde_json::Error> {
        let (mut state, id) = app();
        subscribe_general(&mut state);
        let old = ConversationKey::channel_topic(ChannelId(9), "old");
        reduce(
            &mut state,
            ModelInput::Ui(UiAction::OpenConversation(old.clone())),
        );
        reduce(&mut state, history(&id, &old, vec![])?);
        for (eid, mid) in [(1, 1), (2, 2)] {
            server(
                &mut state,
                &id,
                serde_json::json!({"id": eid, "type": "message", "flags": ["mentioned"],
                                   "message": channel_msg(mid, "old")}),
            );
        }
        let fx = server(
            &mut state,
            &id,
            serde_json::json!({"id": 3, "type": "update_message", "message_id": 1,
                "message_ids": [2, 1], "stream_id": 9, "orig_subject": "old",
                "subject": "new", "edit_timestamp": 5}),
        );
        let fetches = fx
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    Effect::Request {
                        request: AccountRequest::FetchChannelTopics {
                            channel_id: ChannelId(9),
                            ..
                        },
                        ..
                    }
                )
            })
            .count();
        assert_eq!(fetches, 1);
        let new = ConversationKey::channel_topic(ChannelId(9), "new");
        assert!(fx.iter().any(|e| matches!(
            e,
            Effect::MoveMessagesLocal { message_ids, conversation, .. }
                if message_ids == &[MessageId(1), MessageId(2)] && conversation == &new
        )));
        assert!(window(&state).is_empty());
        let acct = state.active();
        assert_eq!(
            acct.map(|a| a.unread.unread_ids(&new)),
            Some(vec![MessageId(1), MessageId(2)])
        );
        assert_eq!(acct.map(|a| a.unread.mention_count()), Some(2));

        // Moving into the open Conversation fetches it again.
        reduce(
            &mut state,
            ModelInput::Ui(UiAction::OpenConversation(new.clone())),
        );
        let fx = server(
            &mut state,
            &id,
            serde_json::json!({"id": 4, "type": "update_message", "message_id": 7,
                "message_ids": [7], "stream_id": 9, "orig_subject": "elsewhere",
                "subject": "new"}),
        );
        assert!(fx.iter().any(|e| matches!(
            e,
            Effect::Request {
                request: AccountRequest::FetchHistory { conversation, .. },
                ..
            } if conversation == &new
        )));
        Ok(())
    }

    #[test]
    fn moves_out_of_a_resyncing_window_do_not_strip_other_history_pages()
    -> Result<(), serde_json::Error> {
        let (mut state, id) = app();
        subscribe_general(&mut state);
        let a = ConversationKey::channel_topic(ChannelId(9), "a");
        let b = ConversationKey::channel_topic(ChannelId(9), "b");
        // The window on `a` is still waiting for its first page.
        reduce(&mut state, ModelInput::Ui(UiAction::OpenConversation(a)));
        assert!(
            state
                .active()
                .is_some_and(|acct| acct.messages.is_awaiting_resync())
        );
        server(
            &mut state,
            &id,
            serde_json::json!({"id": 1, "type": "update_message", "message_id": 7,
                "message_ids": [7], "stream_id": 9, "orig_subject": "a", "subject": "b"}),
        );
        // A page for `b` that was already in flight still carries message 7.
        let fx = reduce(&mut state, history(&id, &b, vec![channel_msg(7, "b")])?);
        assert!(fx.iter().any(|e| matches!(
            e,
            Effect::PersistMessages { messages, .. }
                if messages.iter().map(|m| m.id).collect::<Vec<_>>() == [7]
        )));
        assert!(
            state
                .active()
                .is_some_and(|acct| acct.messages.is_awaiting_resync())
        );
        Ok(())
    }

    #[test]
    fn moving_unread_messages_to_an_unsubscribed_channel_marks_them_read()
    -> Result<(), serde_json::Error> {
        let (mut state, id) = app();
        subscribe_general(&mut state);
        server(
            &mut state,
            &id,
            serde_json::json!({"id": 1, "type": "message", "flags": ["mentioned"],
                               "message": channel_msg(3, "old")}),
        );
        assert_eq!(state.total_unread(), 1);
        server(
            &mut state,
            &id,
            serde_json::json!({"id": 2, "type": "update_message", "message_id": 3,
                "message_ids": [3], "stream_id": 9, "new_stream_id": 12,
                "orig_subject": "old"}),
        );
        let acct = state.active();
        assert_eq!(state.total_unread(), 0);
        assert!(acct.is_some_and(|a| !a.unread.is_unread(MessageId(3))));
        assert!(acct.is_some_and(|a| a.unread.mention_ids().is_empty()));
        assert!(acct.is_some_and(|a| !a.topics.contains_key(&ChannelId(12))));
        Ok(())
    }

    #[test]
    fn mark_unread_uses_message_details_then_the_window() -> Result<(), serde_json::Error> {
        let (mut state, id) = app();
        let conv = ConversationKey::channel_topic(ChannelId(9), "release");
        reduce(
            &mut state,
            ModelInput::Ui(UiAction::OpenConversation(conv.clone())),
        );
        reduce(
            &mut state,
            history(&id, &conv, vec![channel_msg(1, "release")])?,
        );
        let fx = server(
            &mut state,
            &id,
            serde_json::json!({"id": 1, "type": "update_message_flags", "op": "remove",
            "flag": "read", "messages": [1, 20, 21, 22], "all": false,
            "message_details": {
                "20": {"type": "stream", "stream_id": 4, "topic": "x", "mentioned": true},
                "21": {"type": "direct", "user_ids": [5]},
                "22": {"type": "private", "user_ids": []}
            }}),
        );
        assert!(fx.iter().any(|e| matches!(
            e,
            Effect::UpdateMessageFlagsLocal {
                op: FlagOp::Remove,
                all: false,
                ..
            }
        )));
        let acct = state.active();
        let unread = |conv: &ConversationKey| acct.map(|a| a.unread.unread_ids(conv));
        assert_eq!(unread(&conv), Some(vec![MessageId(1)]));
        assert_eq!(
            unread(&ConversationKey::channel_topic(ChannelId(4), "x")),
            Some(vec![MessageId(20)])
        );
        assert_eq!(
            unread(&ConversationKey::direct_message([UserId(1), UserId(5)])),
            Some(vec![MessageId(21)])
        );
        assert_eq!(
            unread(&ConversationKey::direct_message([UserId(1)])),
            Some(vec![MessageId(22)])
        );
        assert_eq!(
            acct.map(|a| a.unread.mention_ids()),
            Some(vec![MessageId(20)])
        );

        server(
            &mut state,
            &id,
            serde_json::json!({"id": 2, "type": "update_message_flags", "op": "add",
                "flag": "starred", "messages": [1], "all": false}),
        );
        server(
            &mut state,
            &id,
            serde_json::json!({"id": 3, "type": "update_message_flags", "op": "add",
                "flag": "read", "messages": [], "all": true}),
        );
        assert_eq!(state.total_unread(), 0);
        assert_eq!(window(&state)[0].flags, ["read", "starred"]);
        Ok(())
    }

    #[test]
    fn subscription_events_add_update_and_remove_channels() {
        let (mut state, id) = app();
        let fx = server(
            &mut state,
            &id,
            serde_json::json!({"id": 1, "type": "subscription", "op": "add",
                "subscriptions": [{"stream_id": 12, "name": "design", "is_muted": true,
                                   "color": "#fff"}]}),
        );
        assert!(fx.iter().any(|e| matches!(
            e,
            Effect::Request {
                request: AccountRequest::FetchChannelTopics {
                    channel_id: ChannelId(12),
                    ..
                },
                ..
            }
        )));
        let channel = |state: &AppState| {
            state
                .active()
                .and_then(|a| a.channels.get(&ChannelId(12)).cloned())
        };
        assert!(channel(&state).is_some_and(|c| c.muted && c.subscribed));
        assert!(
            state
                .active()
                .is_some_and(|a| a.unread.is_channel_muted(ChannelId(12)))
        );
        for (property, value) in [
            ("in_home_view", serde_json::json!(true)),
            ("pin_to_top", serde_json::json!(true)),
            ("color", serde_json::json!("#000")),
            ("name", serde_json::json!("design-team")),
        ] {
            server(
                &mut state,
                &id,
                serde_json::json!({"id": 2, "type": "subscription", "op": "update",
                    "stream_id": 12, "property": property, "value": value}),
            );
        }
        assert_eq!(
            channel(&state),
            Some(ChannelSummary {
                id: ChannelId(12),
                name: "design-team".to_owned(),
                subscribed: true,
                muted: false,
                pinned: true,
                color: Some("#000".to_owned()),
                description: String::new(),
                invite_only: false,
            })
        );
        reduce(
            &mut state,
            ModelInput::Response {
                account: id.clone(),
                response: AccountResponse::TopicsLoaded {
                    channel_id: ChannelId(12),
                    topics: vec![],
                },
            },
        );
        server(
            &mut state,
            &id,
            serde_json::json!({"id": 3, "type": "subscription", "op": "remove",
                "subscriptions": [{"stream_id": 12, "name": "design-team"}]}),
        );
        let left = ChannelSummary {
            id: ChannelId(12),
            name: "design-team".to_owned(),
            subscribed: false,
            muted: false,
            pinned: false,
            color: Some("#000".to_owned()),
            description: String::new(),
            invite_only: false,
        };
        assert_eq!(channel(&state), Some(left), "the name is kept");
        assert!(
            state
                .active()
                .is_some_and(|a| !a.topics.contains_key(&ChannelId(12)))
        );
    }

    #[test]
    fn late_updates_of_a_channel_the_user_left_do_not_mute_or_pin_it() {
        let (mut state, id) = app();
        subscribe_general(&mut state);
        let update = |state: &mut AppState, property: &str| {
            server(
                state,
                &id,
                serde_json::json!({"id": 2, "type": "subscription", "op": "update",
                    "stream_id": 9, "property": property, "value": true}),
            );
        };
        update(&mut state, "pin_to_top");
        assert_eq!(channel(&state, 9), Some(("general", true, false, true)));
        server(
            &mut state,
            &id,
            serde_json::json!({"id": 3, "type": "subscription", "op": "remove",
                "subscriptions": [{"stream_id": 9, "name": "general"}]}),
        );
        update(&mut state, "pin_to_top");
        assert_eq!(channel(&state, 9), Some(("general", false, false, false)));
        update(&mut state, "is_muted");
        assert!(!acct(&state).unread.is_channel_muted(ChannelId(9)));
    }

    #[test]
    fn typing_starts_stops_and_expires_on_tick() {
        let (mut state, id) = app();
        reduce(&mut state, tick_at(1_000));
        let typing = |op: &str, sender: u64| {
            serde_json::json!({"id": 1, "type": "typing", "op": op, "message_type": "direct",
                "sender": {"user_id": sender, "email": "x@zune.test"},
                "recipients": [{"user_id": 1, "email": "me@zune.test"}]})
        };
        let dm = |other: u64| ConversationKey::direct_message([UserId(1), UserId(other)]);
        server(&mut state, &id, typing("start", 5));
        server(&mut state, &id, typing("start", 1));
        server(
            &mut state,
            &id,
            serde_json::json!({"id": 2, "type": "typing", "op": "start",
                "message_type": "channel", "sender": {"user_id": 6}, "stream_id": 9,
                "topic": "release"}),
        );
        let channel = ConversationKey::channel_topic(ChannelId(9), "release");
        let typers = |state: &AppState, conv: &ConversationKey| {
            state
                .active()
                .map(|a| a.active_typers(conv))
                .unwrap_or_default()
        };
        assert_eq!(typers(&state, &dm(5)), [UserId(5)]);
        assert!(typers(&state, &dm(1)).is_empty(), "own typing is ignored");
        assert_eq!(typers(&state, &channel), [UserId(6)]);

        server(&mut state, &id, typing("stop", 5));
        assert!(typers(&state, &dm(5)).is_empty());
        assert!(
            state
                .active()
                .is_some_and(|a| !a.typing.contains_key(&dm(5)))
        );

        // Expiry is 15 s by default: still shown just before, gone at the deadline.
        reduce(&mut state, tick_at(15_999));
        assert_eq!(typers(&state, &channel), [UserId(6)]);
        reduce(&mut state, tick_at(16_000));
        assert!(state.active().is_some_and(|a| a.typing.is_empty()));

        // A new message from the typer clears the indicator.
        server(&mut state, &id, typing("start", 2));
        let fx = server(
            &mut state,
            &id,
            serde_json::json!({"id": 3, "type": "message", "flags": ["read"],
                "message": {"id": 70, "sender_id": 2, "type": "private", "content": "",
                            "timestamp": 1, "display_recipient": [{"id": 1}, {"id": 2}]}}),
        );
        assert!(!fx.is_empty());
        assert!(typers(&state, &dm(2)).is_empty());
    }

    #[test]
    fn register_sets_typing_expiry_and_prunes_topics() -> Result<(), serde_json::Error> {
        let (mut state, id) = app();
        if let Some(acct) = state.accounts.first_mut() {
            acct.note_topic(ChannelId(999), "gone", MessageId(1));
            acct.typing.insert(
                ConversationKey::channel_topic(ChannelId(1), "t"),
                vec![TypingEntry {
                    user_id: UserId(4),
                    expires_at_ms: 99,
                }],
            );
        }
        let register = fixture_register(|_| {})?;
        reduce(
            &mut state,
            ModelInput::QueueReset(QueueReset {
                account: id.clone(),
                register,
                planned_replacement: false,
            }),
        );
        let acct = state.active();
        assert_eq!(acct.map(|a| a.typing_expiry_ms), Some(45_000));
        assert!(acct.is_some_and(|a| a.typing.is_empty()));
        assert!(acct.is_some_and(|a| !a.topics.contains_key(&ChannelId(999))));

        let register = fixture_register(|raw| {
            raw["server_typing_started_expiry_period_milliseconds"] = 0.into();
        })?;
        reduce(
            &mut state,
            ModelInput::QueueReset(QueueReset {
                account: id,
                register,
                planned_replacement: false,
            }),
        );
        assert_eq!(state.active().map(|a| a.typing_expiry_ms), Some(45_000));
        Ok(())
    }

    #[test]
    fn delete_marks_read_and_refreshes_topics() -> Result<(), serde_json::Error> {
        let (mut state, id) = app();
        subscribe_general(&mut state);
        server(
            &mut state,
            &id,
            serde_json::json!({"id": 1, "type": "message", "flags": [],
                               "message": channel_msg(3, "release")}),
        );
        assert_eq!(state.total_unread(), 1);
        let fx = server(
            &mut state,
            &id,
            serde_json::json!({"id": 2, "type": "delete_message", "message_ids": [3, 3],
                "message_type": "stream", "stream_id": 9, "topic": "release"}),
        );
        assert_eq!(state.total_unread(), 0);
        assert!(fx.iter().any(|e| matches!(
            e,
            Effect::DeleteMessagesLocal { message_ids, .. } if message_ids == &[MessageId(3)]
        )));
        assert!(fx.iter().any(|e| matches!(
            e,
            Effect::Request {
                request: AccountRequest::FetchChannelTopics {
                    channel_id: ChannelId(9),
                    ..
                },
                ..
            }
        )));
        Ok(())
    }

    #[test]
    fn mark_conversation_read_sets_the_read_flag_in_the_window() -> Result<(), serde_json::Error> {
        let (mut state, id) = app();
        let conv = ConversationKey::channel_topic(ChannelId(9), "release");
        reduce(
            &mut state,
            ModelInput::Ui(UiAction::OpenConversation(conv.clone())),
        );
        reduce(&mut state, history(&id, &conv, vec![])?);
        reduce(&mut state, ModelInput::Server(id, message_event(1, &[])?));
        reduce(
            &mut state,
            ModelInput::Ui(UiAction::MarkConversationRead(conv)),
        );
        assert_eq!(window(&state)[0].flags, ["read"]);
        Ok(())
    }

    #[test]
    fn local_message_update_debug_hides_content() {
        let update = LocalMessageUpdate {
            message_id: MessageId(4),
            content_html: "<p>secret words</p>".to_owned(),
            plain_text: "secret words".to_owned(),
            last_edit_timestamp: Some(7),
            rendering_only: true,
        };
        let shown = format!("{update:?}");
        assert!(!shown.contains("secret"), "{shown}");
        assert!(shown.contains("content_html_len: 19"), "{shown}");
    }

    fn acct(state: &AppState) -> &AccountState {
        match state.accounts.first() {
            Some(a) => a,
            None => panic!("test state has no account"),
        }
    }

    fn acct_mut(state: &mut AppState) -> &mut AccountState {
        match state.accounts.first_mut() {
            Some(a) => a,
            None => panic!("test state has no account"),
        }
    }

    fn ui(state: &mut AppState, action: UiAction) -> Vec<Effect> {
        reduce(state, ModelInput::Ui(action))
    }

    fn tick(state: &mut AppState, now_ms: u64) -> Vec<Effect> {
        reduce(state, tick_at(now_ms))
    }

    fn edit_draft(state: &mut AppState, key: &DraftKey, text: &str) -> Vec<Effect> {
        ui(
            state,
            UiAction::EditDraft {
                key: key.clone(),
                text: DraftText(text.to_owned()),
            },
        )
    }

    fn typing_ops(fx: &[Effect]) -> Vec<(TypingOp, MessageDestination)> {
        fx.iter()
            .filter_map(|e| match e {
                Effect::Request {
                    request: AccountRequest::SetTyping { request },
                    ..
                } => Some((request.op, request.to.clone())),
                _ => None,
            })
            .collect()
    }

    fn release() -> ConversationKey {
        ConversationKey::channel_topic(ChannelId(9), "release")
    }

    fn release_dest() -> MessageDestination {
        MessageDestination::Channel {
            channel_id: 9,
            topic: "release".to_owned(),
        }
    }

    fn sent_requests(fx: &[Effect]) -> Vec<&SendMessageRequest> {
        fx.iter()
            .filter_map(|e| match e {
                Effect::Request {
                    request: AccountRequest::SendMessage { request },
                    ..
                } => Some(request),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_reply_request_needs_text_a_connection_and_a_known_channel() {
        let mut acct = AccountState::new(AccountId("acct".to_owned()), "https://zune.test");
        acct.user_id = Some(UserId(1));
        acct.connection = ConnectionState::Connected;
        let dm = ConversationKey::direct_message([UserId(1), UserId(2), UserId(3)]);
        let to = |acct: &AccountState, conv: &ConversationKey, text: &str| {
            reply_request(acct, conv, text).map(|r| (r.to, r.content))
        };
        let direct = MessageDestination::Direct {
            user_ids: vec![2, 3],
        };
        let text = "two\n  lines".to_owned();
        assert_eq!(
            to(&acct, &dm, " \ntwo\n  lines\t"),
            Some((direct, text.clone()))
        );
        assert_eq!(to(&acct, &dm, " \n\t"), None);

        assert_eq!(to(&acct, &release(), &text), None, "unknown Channel");
        acct.channels.insert(
            ChannelId(9),
            ChannelSummary {
                id: ChannelId(9),
                name: "releases".to_owned(),
                subscribed: true,
                muted: false,
                pinned: false,
                color: None,
                description: String::new(),
                invite_only: false,
            },
        );
        assert_eq!(
            to(&acct, &release(), &text),
            Some((release_dest(), text.clone()))
        );
        acct.connection = ConnectionState::Connecting;
        assert_eq!(to(&acct, &release(), &text), None);
        assert_eq!(to(&acct, &dm, &text), None);
    }

    #[test]
    fn a_refused_draft_stays_refused_until_it_is_emptied() {
        let (mut state, _) = app();
        let new_topic = DraftKey::NewTopic {
            channel_id: ChannelId(9),
        };
        acct_mut(&mut state).write_error = Some(WriteError::Other("y".to_owned()));
        edit_draft(&mut state, &new_topic, "first post");
        ui(&mut state, UiAction::SendDraft(new_topic.clone()));
        let refused = SendState::Failed {
            key: new_topic.clone(),
            error: "Enter a topic name.".to_owned(),
        };
        ui(&mut state, UiAction::OpenConversation(release()));
        assert_eq!(acct(&state).write_error, None);
        let here = DraftKey::Conversation(release());
        let shown = |state: &AppState, key| acct(state).send_state.for_composer(Some(key)).clone();
        assert_eq!(shown(&state, &here), SendState::Idle);
        assert_eq!(shown(&state, &new_topic), refused);

        // A message on its way hides it for a while.
        edit_draft(&mut state, &here, "hello");
        ui(&mut state, UiAction::SendDraft(here.clone()));
        assert!(acct(&state).send_state.is_sending());

        // Blank Drafts are never submitted.
        edit_draft(&mut state, &here, "   ");
        assert!(sent_requests(&ui(&mut state, UiAction::SendDraft(here))).is_empty());
        assert_eq!(acct(&state).outbox.len(), 1);

        acct_mut(&mut state).outbox.clear();
        edit_draft(&mut state, &DraftKey::Conversation(release()), "");
        ui(&mut state, UiAction::SendDraft(new_topic.clone()));
        assert_eq!(acct(&state).send_state, refused);
        edit_draft(&mut state, &new_topic, "");
        assert_eq!(acct(&state).send_state, SendState::Idle);
    }

    #[test]
    fn new_topic_send_needs_a_name_before_feature_level_334() {
        let (mut state, id) = app();
        let key = DraftKey::NewTopic {
            channel_id: ChannelId(9),
        };
        edit_draft(&mut state, &key, "first post");

        acct_mut(&mut state).feature_level = 333;
        let fx = ui(&mut state, UiAction::SendDraft(key.clone()));
        assert!(fx.is_empty(), "{fx:?}");
        assert_eq!(
            acct(&state).send_state,
            SendState::Failed {
                key: key.clone(),
                error: "Enter a topic name.".to_owned()
            }
        );

        // A whitespace-only name counts as empty.
        ui(
            &mut state,
            UiAction::SetNewTopicName {
                channel_id: ChannelId(9),
                topic: "  ".to_owned(),
            },
        );
        assert!(ui(&mut state, UiAction::SendDraft(key.clone())).is_empty());

        ui(
            &mut state,
            UiAction::SetNewTopicName {
                channel_id: ChannelId(9),
                topic: " ship it ".to_owned(),
            },
        );
        let fx = ui(&mut state, UiAction::RetrySend(key.clone()));
        let requests = sent_requests(&fx);
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].to,
            MessageDestination::Channel {
                channel_id: 9,
                topic: "ship it".to_owned()
            }
        );
        assert_eq!(requests[0].content, "first post");
        let sent = requests[0].local_id.clone().unwrap_or_default();
        assert!(fx.contains(&Effect::ClearDraft {
            account: acct(&state).id.clone(),
            key: key.clone(),
        }));
        assert!(acct(&state).new_topic_names.is_empty());
        assert!(!acct(&state).drafts.contains_key(&key));
        reduce(
            &mut state,
            ModelInput::Response {
                account: id,
                response: AccountResponse::SendFinished {
                    local_id: sent,
                    result: Ok(MessageId(70)),
                },
            },
        );
        assert_eq!(acct(&state).send_state, SendState::Idle);

        // From FL 334 an empty name sends to the general chat Topic.
        acct_mut(&mut state).feature_level = 334;
        edit_draft(&mut state, &key, "second post");
        let fx = ui(&mut state, UiAction::SendDraft(key));
        let requests = sent_requests(&fx);
        assert_eq!(
            requests.first().map(|r| r.to.clone()),
            Some(MessageDestination::Channel {
                channel_id: 9,
                topic: String::new()
            })
        );
    }

    #[test]
    fn set_new_topic_name_stores_and_removes() {
        let (mut state, _) = app();
        let set = |state: &mut AppState, topic: &str| {
            ui(
                state,
                UiAction::SetNewTopicName {
                    channel_id: ChannelId(4),
                    topic: topic.to_owned(),
                },
            )
        };
        assert!(set(&mut state, "plans").is_empty());
        assert_eq!(
            acct(&state)
                .new_topic_names
                .get(&ChannelId(4))
                .map(String::as_str),
            Some("plans")
        );
        set(&mut state, "");
        assert!(acct(&state).new_topic_names.is_empty());
    }

    #[test]
    fn outgoing_typing_starts_throttles_and_stops_on_clear() {
        let (mut state, _) = app();
        let key = DraftKey::Conversation(release());
        tick(&mut state, 1_000);
        let fx = edit_draft(&mut state, &key, "h");
        assert_eq!(typing_ops(&fx), vec![(TypingOp::Start, release_dest())]);
        assert_eq!(
            acct(&state).outgoing_typing,
            Some(OutgoingTypingState {
                conversation: release(),
                last_sent_ms: 1_000,
                last_edited_ms: 1_000,
            })
        );

        // Within typing_started_wait_ms only the edit time moves.
        tick(&mut state, 4_000);
        let fx = edit_draft(&mut state, &key, "he");
        assert!(typing_ops(&fx).is_empty(), "{fx:?}");
        assert_eq!(
            acct(&state)
                .outgoing_typing
                .as_ref()
                .map(|t| (t.last_sent_ms, t.last_edited_ms)),
            Some((1_000, 4_000))
        );

        // Past it, `start` is sent again.
        tick(&mut state, 8_000);
        edit_draft(&mut state, &key, "hel");
        tick(&mut state, 11_000);
        let fx = edit_draft(&mut state, &key, "hell");
        assert_eq!(typing_ops(&fx), vec![(TypingOp::Start, release_dest())]);
        assert_eq!(
            acct(&state)
                .outgoing_typing
                .as_ref()
                .map(|t| t.last_sent_ms),
            Some(11_000)
        );

        // Clearing the Draft sends `stop`, and the Draft is cleared without a revision bump.
        let fx = edit_draft(&mut state, &key, "  ");
        assert_eq!(typing_ops(&fx), vec![(TypingOp::Stop, release_dest())]);
        assert_eq!(acct(&state).outgoing_typing, None);
        let fx = edit_draft(&mut state, &key, "");
        assert!(typing_ops(&fx).is_empty());
        assert_eq!(acct(&state).draft_revision, 0);
    }

    #[test]
    fn outgoing_typing_respects_register_waits_and_connection() -> Result<(), serde_json::Error> {
        let (mut state, id) = app();
        let register = fixture_register(|raw| {
            raw["server_typing_started_wait_period_milliseconds"] = 2_000.into();
            raw["server_typing_stopped_wait_period_milliseconds"] = 3_000.into();
        })?;
        reduce(
            &mut state,
            ModelInput::QueueReset(QueueReset {
                account: id,
                register,
                planned_replacement: false,
            }),
        );
        assert_eq!(acct(&state).typing_started_wait_ms, 2_000);
        assert_eq!(acct(&state).typing_stopped_wait_ms, 3_000);

        let key = DraftKey::Conversation(release());
        edit_draft(&mut state, &key, "a");
        tick(&mut state, 1_500);
        assert!(typing_ops(&edit_draft(&mut state, &key, "ab")).is_empty());
        assert!(typing_ops(&tick(&mut state, 2_000)).is_empty());
        let fx = edit_draft(&mut state, &key, "abc");
        assert_eq!(typing_ops(&fx), vec![(TypingOp::Start, release_dest())]);
        assert!(typing_ops(&tick(&mut state, 4_999)).is_empty());
        let fx = tick(&mut state, 5_000);
        assert_eq!(typing_ops(&fx), vec![(TypingOp::Stop, release_dest())]);

        // Offline edits never start typing.
        acct_mut(&mut state).connection = ConnectionState::Offline;
        let fx = edit_draft(&mut state, &key, "abc");
        assert!(typing_ops(&fx).is_empty());
        assert_eq!(acct(&state).outgoing_typing, None);

        // New-Topic Drafts have no Conversation to type in yet.
        acct_mut(&mut state).connection = ConnectionState::Connected;
        let fx = edit_draft(
            &mut state,
            &DraftKey::NewTopic {
                channel_id: ChannelId(9),
            },
            "abc",
        );
        assert!(typing_ops(&fx).is_empty());
        Ok(())
    }

    #[test]
    fn outgoing_typing_moves_with_the_conversation() {
        let (mut state, _) = app();
        let dm = ConversationKey::direct_message([UserId(1), UserId(5)]);
        let dm_dest = MessageDestination::Direct { user_ids: vec![5] };
        edit_draft(&mut state, &DraftKey::Conversation(release()), "a");

        // Typing in another Conversation's Draft stops the old one first.
        let fx = edit_draft(&mut state, &DraftKey::Conversation(dm.clone()), "b");
        assert_eq!(
            typing_ops(&fx),
            vec![
                (TypingOp::Stop, release_dest()),
                (TypingOp::Start, dm_dest.clone())
            ]
        );

        // Opening the same Conversation keeps typing; opening another stops it.
        let fx = ui(&mut state, UiAction::OpenConversation(dm.clone()));
        assert!(typing_ops(&fx).is_empty());
        assert!(acct(&state).outgoing_typing.is_some());
        let fx = ui(&mut state, UiAction::OpenConversation(release()));
        assert_eq!(typing_ops(&fx), vec![(TypingOp::Stop, dm_dest)]);
        assert_eq!(acct(&state).outgoing_typing, None);
    }

    #[test]
    fn sending_stops_typing_in_that_conversation_only() {
        let (mut state, _) = app();
        let key = DraftKey::Conversation(release());
        edit_draft(&mut state, &key, "done");
        let fx = ui(&mut state, UiAction::SendDraft(key));
        assert_eq!(sent_requests(&fx).len(), 1);
        assert_eq!(typing_ops(&fx), vec![(TypingOp::Stop, release_dest())]);
        assert_eq!(acct(&state).outgoing_typing, None);

        // A Draft of another Conversation leaves typing alone.
        let (mut state, _) = app();
        let other = DraftKey::Conversation(ConversationKey::channel_topic(ChannelId(9), "other"));
        acct_mut(&mut state)
            .drafts
            .insert(other.clone(), DraftText("x".to_owned()));
        edit_draft(&mut state, &DraftKey::Conversation(release()), "typing");
        let fx = ui(&mut state, UiAction::SendDraft(other));
        assert!(typing_ops(&fx).is_empty());
        assert!(acct(&state).outgoing_typing.is_some());
    }

    #[test]
    fn tick_stops_idle_typing_and_queue_reset_forgets_it() -> Result<(), serde_json::Error> {
        let (mut state, id) = app();
        let key = DraftKey::Conversation(release());
        tick(&mut state, 10_000);
        edit_draft(&mut state, &key, "a");
        tick(&mut state, 12_000);
        edit_draft(&mut state, &key, "ab");
        // 4.9 s after the last edit: not idle yet.
        assert!(typing_ops(&tick(&mut state, 16_900)).is_empty());
        let fx = tick(&mut state, 17_000);
        assert_eq!(typing_ops(&fx), vec![(TypingOp::Stop, release_dest())]);
        assert_eq!(acct(&state).outgoing_typing, None);
        assert!(typing_ops(&tick(&mut state, 30_000)).is_empty());

        edit_draft(&mut state, &key, "abc");
        assert!(acct(&state).outgoing_typing.is_some());
        let fx = reduce(
            &mut state,
            ModelInput::QueueReset(QueueReset {
                account: id,
                register: fixture_register(|_| {})?,
                planned_replacement: false,
            }),
        );
        assert!(typing_ops(&fx).is_empty());
        assert_eq!(acct(&state).outgoing_typing, None);
        Ok(())
    }

    fn edit_state(state: &AppState) -> Option<EditMessageState> {
        acct(state).editing.clone()
    }

    #[test]
    fn edit_message_loads_saves_and_finishes() {
        let (mut state, id) = app();
        let fx = ui(&mut state, UiAction::BeginEditMessage(MessageId(5)));
        assert_eq!(
            fx,
            vec![Effect::Request {
                account: id.clone(),
                request: AccountRequest::FetchRawMessage {
                    message_id: MessageId(5),
                },
            }]
        );
        assert!(edit_state(&state).is_some_and(|e| e.loading && e.message_id == MessageId(5)));

        // Saving while loading does nothing; a result for another message is ignored.
        assert!(ui(&mut state, UiAction::SaveEditMessage).is_empty());
        reduce(
            &mut state,
            ModelInput::Response {
                account: id.clone(),
                response: AccountResponse::RawMessageLoaded {
                    message_id: MessageId(6),
                    result: Ok("other".to_owned()),
                },
            },
        );
        assert!(edit_state(&state).is_some_and(|e| e.loading));

        reduce(
            &mut state,
            ModelInput::Response {
                account: id.clone(),
                response: AccountResponse::RawMessageLoaded {
                    message_id: MessageId(5),
                    result: Ok("old **text**".to_owned()),
                },
            },
        );
        assert!(edit_state(&state).is_some_and(|e| !e.loading
            && e.content == DraftText("old **text**".to_owned())
            && e.error.is_none()));

        ui(
            &mut state,
            UiAction::UpdateEditContent(DraftText("   ".to_owned())),
        );
        assert!(ui(&mut state, UiAction::SaveEditMessage).is_empty());

        ui(
            &mut state,
            UiAction::UpdateEditContent(DraftText("new text".to_owned())),
        );
        let fx = ui(&mut state, UiAction::SaveEditMessage);
        assert_eq!(
            fx,
            vec![Effect::Request {
                account: id.clone(),
                request: AccountRequest::EditMessage {
                    message_id: MessageId(5),
                    request: UpdateMessageRequest {
                        content: Some("new text".to_owned()),
                        ..Default::default()
                    },
                },
            }]
        );
        assert!(edit_state(&state).is_some_and(|e| e.saving));
        // While saving, edits and repeated saves are ignored.
        ui(
            &mut state,
            UiAction::UpdateEditContent(DraftText("changed".to_owned())),
        );
        assert!(ui(&mut state, UiAction::SaveEditMessage).is_empty());
        assert!(edit_state(&state).is_some_and(|e| e.content == DraftText("new text".to_owned())));

        reduce(
            &mut state,
            ModelInput::Response {
                account: id.clone(),
                response: AccountResponse::EditMessageFinished {
                    message_id: MessageId(5),
                    result: Err("Your organization has turned off message editing".to_owned()),
                },
            },
        );
        assert!(edit_state(&state).is_some_and(|e| !e.saving
            && e.error.as_deref() == Some("Your organization has turned off message editing")));

        // Offline, the save fails in place.
        acct_mut(&mut state).connection = ConnectionState::Offline;
        assert!(ui(&mut state, UiAction::SaveEditMessage).is_empty());
        assert!(edit_state(&state).is_some_and(
            |e| !e.saving && e.error.as_deref() == Some("Offline. Connect to save edits.")
        ));

        acct_mut(&mut state).connection = ConnectionState::Connected;
        assert_eq!(ui(&mut state, UiAction::SaveEditMessage).len(), 1);
        assert!(edit_state(&state).is_some_and(|e| e.saving && e.error.is_none()));
        // A finish for another message leaves the edit box alone.
        reduce(
            &mut state,
            ModelInput::Response {
                account: id.clone(),
                response: AccountResponse::EditMessageFinished {
                    message_id: MessageId(6),
                    result: Ok(()),
                },
            },
        );
        assert!(edit_state(&state).is_some());
        reduce(
            &mut state,
            ModelInput::Response {
                account: id,
                response: AccountResponse::EditMessageFinished {
                    message_id: MessageId(5),
                    result: Ok(()),
                },
            },
        );
        assert_eq!(edit_state(&state), None);
    }

    #[test]
    fn edit_message_load_error_offline_start_and_cancel() {
        let (mut state, id) = app();
        acct_mut(&mut state).connection = ConnectionState::Connecting;
        let fx = ui(&mut state, UiAction::BeginEditMessage(MessageId(5)));
        assert!(fx.is_empty());
        assert_eq!(edit_state(&state), None);
        assert_eq!(
            acct(&state).write_error.as_ref().and_then(WriteError::text),
            Some("Offline. Connect to edit messages.")
        );
        ui(&mut state, UiAction::DismissWriteError);
        assert_eq!(acct(&state).write_error, None);

        acct_mut(&mut state).connection = ConnectionState::Connected;
        ui(&mut state, UiAction::BeginEditMessage(MessageId(5)));
        reduce(
            &mut state,
            ModelInput::Response {
                account: id.clone(),
                response: AccountResponse::RawMessageLoaded {
                    message_id: MessageId(5),
                    result: Err("Invalid message(s)".to_owned()),
                },
            },
        );
        assert!(edit_state(&state).is_some_and(|e| !e.loading
            && !e.loaded
            && e.error.as_deref() == Some("Invalid message(s)")
            && e.content.0.is_empty()));
        assert!(ui(&mut state, UiAction::SaveEditMessage).is_empty());
        // Text typed into an edit whose source never arrived must not replace the message.
        ui(
            &mut state,
            UiAction::UpdateEditContent(DraftText("typo fixed".to_owned())),
        );
        assert!(edit_state(&state).is_some_and(|e| e.content.0.is_empty()));
        if let Some(edit) = acct_mut(&mut state).editing.as_mut() {
            edit.content = DraftText("typo fixed".to_owned());
        }
        assert!(ui(&mut state, UiAction::SaveEditMessage).is_empty());
        assert!(edit_state(&state).is_some_and(|e| !e.saving));

        // Pressing Edit again fetches the source again.
        assert_eq!(
            ui(&mut state, UiAction::BeginEditMessage(MessageId(5))).len(),
            1
        );
        reduce(
            &mut state,
            ModelInput::Response {
                account: id.clone(),
                response: AccountResponse::RawMessageLoaded {
                    message_id: MessageId(5),
                    result: Ok("the original".to_owned()),
                },
            },
        );
        assert!(
            edit_state(&state)
                .is_some_and(|e| e.loaded && e.error.is_none() && e.content.0 == "the original")
        );

        ui(&mut state, UiAction::CancelEditMessage);
        assert_eq!(edit_state(&state), None);
        // A late result after cancelling does not reopen the edit box.
        reduce(
            &mut state,
            ModelInput::Response {
                account: id,
                response: AccountResponse::RawMessageLoaded {
                    message_id: MessageId(5),
                    result: Ok("late".to_owned()),
                },
            },
        );
        assert_eq!(edit_state(&state), None);
    }

    #[test]
    fn delete_message_needs_a_connection_and_reports_failures() {
        let (mut state, id) = app();
        acct_mut(&mut state).connection = ConnectionState::Offline;
        assert!(ui(&mut state, UiAction::DeleteMessage(MessageId(5))).is_empty());
        assert_eq!(
            acct(&state).write_error.as_ref().and_then(WriteError::text),
            Some("Offline. Connect to delete messages.")
        );

        acct_mut(&mut state).connection = ConnectionState::Connected;
        ui(&mut state, UiAction::DismissWriteError);
        let fx = ui(&mut state, UiAction::DeleteMessage(MessageId(5)));
        assert_eq!(
            fx,
            vec![Effect::Request {
                account: id.clone(),
                request: AccountRequest::DeleteMessage {
                    message_id: MessageId(5),
                },
            }]
        );

        reduce(
            &mut state,
            ModelInput::Response {
                account: id.clone(),
                response: AccountResponse::DeleteMessageFinished {
                    message_id: MessageId(5),
                    result: Err(DeleteFailure::Request("network error".to_owned())),
                },
            },
        );
        assert_eq!(
            acct(&state).write_error,
            Some(WriteError::DeleteFailed("network error".to_owned()))
        );

        // Deleting the message being edited closes the edit box; other edits stay open.
        ui(&mut state, UiAction::BeginEditMessage(MessageId(8)));
        reduce(
            &mut state,
            ModelInput::Response {
                account: id.clone(),
                response: AccountResponse::DeleteMessageFinished {
                    message_id: MessageId(5),
                    result: Ok(()),
                },
            },
        );
        assert!(edit_state(&state).is_some());
        reduce(
            &mut state,
            ModelInput::Response {
                account: id,
                response: AccountResponse::DeleteMessageFinished {
                    message_id: MessageId(8),
                    result: Ok(()),
                },
            },
        );
        assert_eq!(edit_state(&state), None);
    }

    #[test]
    fn a_refused_delete_says_why() {
        let (mut state, id) = app();
        state.unix_secs = 10_000;
        acct_mut(&mut state)
            .archived_channels
            .insert(ChannelId(4), true);
        let mut answer = |limit: Option<u64>, failure: DeleteFailure| {
            acct_mut(&mut state).message_delete_limit_secs = limit;
            ui(&mut state, UiAction::DismissWriteError);
            reduce(
                &mut state,
                ModelInput::Response {
                    account: id.clone(),
                    response: AccountResponse::DeleteMessageFinished {
                        message_id: MessageId(5),
                        result: Err(failure),
                    },
                },
            );
            acct(&state).write_error.clone()
        };
        let refused = |sender: u64, channel: Option<u64>| DeleteFailure::Refused {
            sent_at: Some(9_000),
            sender: Some(UserId(sender)),
            channel: channel.map(ChannelId),
        };
        let sent = refused(1, None);
        assert_eq!(
            answer(Some(600), sent.clone()),
            Some(WriteError::Delete(DeleteError::TooLate))
        );
        assert_eq!(
            answer(Some(6_000), sent.clone()),
            Some(WriteError::Delete(DeleteError::NotAllowed))
        );
        assert_eq!(
            answer(None, sent),
            Some(WriteError::Delete(DeleteError::NotAllowed))
        );
        assert_eq!(
            answer(None, DeleteFailure::Gone),
            Some(WriteError::Delete(DeleteError::Gone))
        );
        // Somebody else's old message is about permission, never the time limit.
        assert_eq!(
            answer(Some(600), refused(2, None)),
            Some(WriteError::Delete(DeleteError::NotAllowed))
        );
        assert_eq!(
            answer(None, DeleteFailure::Unexplained),
            Some(WriteError::Delete(DeleteError::Unexplained))
        );
        assert_eq!(
            answer(None, DeleteFailure::Request("rate limited".to_owned())),
            Some(WriteError::DeleteFailed("rate limited".to_owned()))
        );
        assert_eq!(
            answer(Some(600), refused(1, Some(4))),
            Some(WriteError::Delete(DeleteError::Archived))
        );

        // A later failure takes the banner over from the refused delete.
        reduce(
            &mut state,
            ModelInput::Response {
                account: id,
                response: AccountResponse::ReactionFinished {
                    message_id: MessageId(5),
                    result: Err("rate limited".to_owned()),
                },
            },
        );
        assert_eq!(
            acct(&state).write_error,
            Some(WriteError::Other("rate limited".to_owned()))
        );
    }

    #[test]
    fn the_delete_time_limit_comes_from_register_and_realm_events() -> Result<(), serde_json::Error>
    {
        let (mut state, id) = app();
        queue_reset(&mut state, &id, |raw| {
            raw["realm_message_content_delete_limit_seconds"] = 600.into();
        })?;
        assert_eq!(acct(&state).message_delete_limit_secs, Some(600));
        let event = serde_json::from_value(serde_json::json!({
            "id": 1,
            "type": "realm",
            "op": "update_dict",
            "property": "default",
            "data": { "message_content_delete_limit_seconds": null },
        }))?;
        reduce(&mut state, ModelInput::Server(id, event));
        assert_eq!(acct(&state).message_delete_limit_secs, None);
        Ok(())
    }

    #[test]
    fn toggle_reaction_adds_or_removes_by_own_reaction() -> Result<(), serde_json::Error> {
        let (mut state, id) = app();
        let conv = release();
        ui(&mut state, UiAction::OpenConversation(conv.clone()));
        let mut msg = channel_msg(3, "release");
        msg["reactions"] = serde_json::json!([
            {"emoji_name": "+1", "emoji_code": "1f44d", "reaction_type": "unicode_emoji",
             "user_id": 1},
            {"emoji_name": "tada", "emoji_code": "1f389", "reaction_type": "unicode_emoji",
             "user_id": 2}
        ]);
        reduce(&mut state, history(&id, &conv, vec![msg])?);
        let toggle = |state: &mut AppState, name: &str, code: &str| {
            ui(
                state,
                UiAction::ToggleReaction {
                    message_id: MessageId(3),
                    emoji_name: name.to_owned(),
                    emoji_code: code.to_owned(),
                    reaction_type: "unicode_emoji".to_owned(),
                },
            )
        };
        let expect = |name: &str, code: &str, add: bool| Effect::Request {
            account: id.clone(),
            request: AccountRequest::ToggleReaction {
                message_id: MessageId(3),
                add,
                request: ReactionRequest {
                    emoji_name: name.to_owned(),
                    emoji_code: Some(code.to_owned()),
                    reaction_type: Some("unicode_emoji".to_owned()),
                },
            },
        };
        // User 1 already reacted with +1, so it is removed.
        assert_eq!(
            toggle(&mut state, "+1", "1f44d"),
            vec![expect("+1", "1f44d", false)]
        );
        // Only user 2 reacted with tada, so user 1 adds it.
        assert_eq!(
            toggle(&mut state, "tada", "1f389"),
            vec![expect("tada", "1f389", true)]
        );
        // A message outside the window gets an add.
        let fx = ui(
            &mut state,
            UiAction::ToggleReaction {
                message_id: MessageId(99),
                emoji_name: "+1".to_owned(),
                emoji_code: "1f44d".to_owned(),
                reaction_type: "unicode_emoji".to_owned(),
            },
        );
        assert!(matches!(
            fx.as_slice(),
            [Effect::Request {
                request: AccountRequest::ToggleReaction { add: true, .. },
                ..
            }]
        ));

        reduce(
            &mut state,
            ModelInput::Response {
                account: id.clone(),
                response: AccountResponse::ReactionFinished {
                    message_id: MessageId(3),
                    result: Ok(()),
                },
            },
        );
        assert_eq!(acct(&state).write_error, None);
        reduce(
            &mut state,
            ModelInput::Response {
                account: id,
                response: AccountResponse::ReactionFinished {
                    message_id: MessageId(3),
                    result: Err("Reaction doesn't exist.".to_owned()),
                },
            },
        );
        assert_eq!(
            acct(&state).write_error.as_ref().and_then(WriteError::text),
            Some("Reaction doesn't exist.")
        );

        acct_mut(&mut state).connection = ConnectionState::Offline;
        ui(&mut state, UiAction::DismissWriteError);
        assert!(toggle(&mut state, "+1", "1f44d").is_empty());
        assert_eq!(
            acct(&state).write_error.as_ref().and_then(WriteError::text),
            Some("Offline. Connect to react to messages.")
        );
        Ok(())
    }

    fn uploaded(id: &AccountId, key: &DraftKey, filename: &str, url: &str) -> ModelInput {
        ModelInput::FileUploaded {
            account: id.clone(),
            key: key.clone(),
            filename: filename.to_owned(),
            result: Ok(url.to_owned()),
        }
    }

    #[test]
    fn file_upload_appends_a_link_to_the_draft() {
        let (mut state, id) = app();
        let key = DraftKey::Conversation(release());
        reduce(
            &mut state,
            ModelInput::UploadStarted {
                account: id.clone(),
                key: key.clone(),
            },
        );
        assert_eq!(acct(&state).upload_state, UploadState::Uploading);

        // Into an empty Draft: no leading space.
        let fx = reduce(
            &mut state,
            uploaded(&id, &key, "a.png", "/user_uploads/1/ab/a.png"),
        );
        let text = "[a.png](/user_uploads/1/ab/a.png)";
        assert_eq!(
            fx,
            vec![Effect::PersistDraft {
                account: id.clone(),
                key: key.clone(),
                text: DraftText(text.to_owned()),
            }]
        );
        assert_eq!(acct(&state).upload_state, UploadState::Idle);
        assert_eq!(acct(&state).draft_revision, 1);

        // After text without trailing whitespace, a space separates the link.
        reduce(&mut state, uploaded(&id, &key, "b.txt", "/u/b.txt"));
        assert_eq!(
            acct(&state).drafts.get(&key).map(|t| t.0.as_str()),
            Some("[a.png](/user_uploads/1/ab/a.png) [b.txt](/u/b.txt)")
        );
        assert_eq!(acct(&state).draft_revision, 2);

        // After trailing whitespace, none is added.
        edit_draft(&mut state, &key, "see:\n");
        assert_eq!(acct(&state).draft_revision, 2);
        reduce(&mut state, uploaded(&id, &key, "c.txt", "/u/c.txt"));
        assert_eq!(
            acct(&state).drafts.get(&key).map(|t| t.0.as_str()),
            Some("see:\n[c.txt](/u/c.txt)")
        );
        assert_eq!(acct(&state).draft_revision, 3);
    }

    #[test]
    fn file_upload_link_escapes_markdown() {
        assert_eq!(
            upload_link("a]b[c\\d\r\n.png", "/user_uploads/1/x/a b(1).png"),
            "[a\\]b\\[c\\\\d.png](/user_uploads/1/x/a%20b%281%29.png)"
        );
        assert_eq!(
            upload_link("evil](javascript:x)\n", "/u/ok"),
            "[evil\\](javascript:x)](/u/ok)"
        );
        assert_eq!(upload_link("\r\n", "/u/x\ny"), "[file](/u/x%0Ay)");
    }

    #[test]
    fn file_upload_failure_keeps_the_draft() {
        let (mut state, id) = app();
        let key = DraftKey::Conversation(release());
        edit_draft(&mut state, &key, "draft");
        let fx = reduce(
            &mut state,
            ModelInput::FileUploaded {
                account: id,
                key: key.clone(),
                filename: "big.iso".to_owned(),
                result: Err("File too large".to_owned()),
            },
        );
        assert!(fx.is_empty());
        assert_eq!(
            acct(&state).upload_state,
            UploadState::Failed {
                reason: "File too large".to_owned()
            }
        );
        assert_eq!(
            acct(&state).drafts.get(&key),
            Some(&DraftText("draft".to_owned()))
        );
        assert_eq!(acct(&state).draft_revision, 0);
    }

    #[test]
    fn a_received_draft_goes_below_typed_text_and_only_once() {
        let (mut state, id) = app();
        let key = DraftKey::Conversation(release());
        let receive = |state: &mut AppState, text: &str| {
            let fx = reduce(
                state,
                ModelInput::DraftReceived(DraftLoaded {
                    account: id.clone(),
                    key: key.clone(),
                    text: DraftText(text.to_owned()),
                }),
            );
            let saved = fx.into_iter().find_map(|effect| match effect {
                Effect::PersistDraft { text, .. } => Some(text.0),
                _ => None,
            });
            let shown = acct(state).drafts.get(&key).map(|draft| draft.0.clone());
            (saved, shown, acct(state).draft_revision)
        };
        let both = |text: &str| (Some(text.to_owned()), Some(text.to_owned()));
        let (saved, shown, revision) = receive(&mut state, "yes");
        assert_eq!(((saved, shown), revision), (both("yes"), 1));
        assert_eq!(receive(&mut state, "yes"), (None, both("yes").1, 1));
        edit_draft(&mut state, &key, "I typed: yes\n");
        let (saved, shown, revision) = receive(&mut state, "yes");
        assert_eq!(((saved, shown), revision), (both("I typed: yes\n\nyes"), 2));
        let twice = receive(&mut state, "yes");
        assert_eq!(twice, (None, both("I typed: yes\n\nyes").1, 2));
        edit_draft(&mut state, &key, " \n");
        assert_eq!(receive(&mut state, "ok").1.as_deref(), Some("ok"));
    }

    #[test]
    fn draft_loaded_bumps_the_revision_unless_empty() {
        let (mut state, id) = app();
        let key = DraftKey::Conversation(release());
        let load = |state: &mut AppState, text: &str| {
            reduce(
                state,
                ModelInput::DraftLoaded(DraftLoaded {
                    account: id.clone(),
                    key: key.clone(),
                    text: DraftText(text.to_owned()),
                }),
            )
        };
        load(&mut state, "");
        assert!(acct(&state).drafts.is_empty());
        assert_eq!(acct(&state).draft_revision, 0);
        load(&mut state, "saved");
        assert_eq!(
            acct(&state).drafts.get(&key),
            Some(&DraftText("saved".to_owned()))
        );
        assert_eq!(acct(&state).draft_revision, 1);
        edit_draft(&mut state, &key, "saved and more");
        assert_eq!(acct(&state).draft_revision, 1);
    }

    #[test]
    fn register_sets_custom_emoji_upload_limit_and_typing_waits() -> Result<(), serde_json::Error> {
        let (mut state, id) = app();
        assert_eq!(acct(&state).max_file_upload_size_mib, 25);
        assert_eq!(acct(&state).max_avatar_file_size_mib, 5);
        assert_eq!(acct(&state).typing_started_wait_ms, 10_000);
        assert_eq!(acct(&state).typing_stopped_wait_ms, 5_000);
        let register = fixture_register(|raw| {
            raw["max_file_upload_size_mib"] = 100.into();
            raw["max_avatar_file_size_mib"] = 2.into();
            raw["realm_emoji"] = serde_json::json!({
                "3": {"id": "3", "name": "zebra", "source_url": "/e/3.png"},
                "1": {"id": "1", "name": "apple", "source_url": "/e/1.png", "deactivated": true},
                "2": {"id": "2", "name": "apple", "source_url": "/e/2.png", "deactivated": false},
                "10": {"id": "10", "name": "apple", "source_url": "/e/10.png"}
            });
        })?;
        reduce(
            &mut state,
            ModelInput::QueueReset(QueueReset {
                account: id.clone(),
                register,
                planned_replacement: false,
            }),
        );
        let a = acct(&state);
        assert_eq!(a.max_file_upload_size_mib, 100);
        assert_eq!(a.max_avatar_file_size_mib, 2);
        assert_eq!(a.typing_started_wait_ms, 30_000);
        assert_eq!(a.typing_stopped_wait_ms, 12_000);
        let emoji: Vec<(&str, &str)> = a
            .custom_emoji
            .iter()
            .map(|e| (e.name.as_str(), e.id.as_str()))
            .collect();
        assert_eq!(
            emoji,
            [
                ("apple", "1"),
                ("apple", "10"),
                ("apple", "2"),
                ("zebra", "3")
            ]
        );
        let active: Vec<&str> = a.active_custom_emoji().map(|e| e.id.as_str()).collect();
        assert_eq!(active, ["10", "2", "3"]);

        // Zero values keep the previous settings; an absent emoji map keeps the list.
        let register = fixture_register(|raw| {
            raw["max_file_upload_size_mib"] = 0.into();
            raw["max_avatar_file_size_mib"] = 0.into();
            raw["server_typing_started_wait_period_milliseconds"] = 0.into();
            raw["server_typing_stopped_wait_period_milliseconds"] = 0.into();
            if let Some(obj) = raw.as_object_mut() {
                obj.remove("realm_emoji");
            }
        })?;
        reduce(
            &mut state,
            ModelInput::QueueReset(QueueReset {
                account: id,
                register,
                planned_replacement: false,
            }),
        );
        let a = acct(&state);
        assert_eq!(a.max_file_upload_size_mib, 100);
        assert_eq!(a.max_avatar_file_size_mib, 2);
        assert_eq!(a.typing_started_wait_ms, 30_000);
        assert_eq!(a.typing_stopped_wait_ms, 12_000);
        assert_eq!(a.custom_emoji.len(), 4);
        Ok(())
    }

    fn queue_reset(
        state: &mut AppState,
        id: &AccountId,
        edit: impl FnOnce(&mut serde_json::Value),
    ) -> Result<(), serde_json::Error> {
        let register = fixture_register(edit)?;
        reduce(
            state,
            ModelInput::QueueReset(QueueReset {
                account: id.clone(),
                register,
                planned_replacement: false,
            }),
        );
        Ok(())
    }

    /// `(name, is_bot, is_active)` of user `id`.
    fn user(state: &AppState, id: u64) -> Option<(&str, bool, bool)> {
        let user = acct(state).users.get(&UserId(id))?;
        Some((user.full_name.as_str(), user.is_bot, user.is_active))
    }

    /// `(name, subscribed, muted, pinned)` of Channel `id`.
    fn channel(state: &AppState, id: u64) -> Option<(&str, bool, bool, bool)> {
        let c = acct(state).channels.get(&ChannelId(id))?;
        Some((c.name.as_str(), c.subscribed, c.muted, c.pinned))
    }

    #[test]
    fn register_merges_inactive_users_and_bots() -> Result<(), serde_json::Error> {
        let (mut state, id) = app();
        queue_reset(&mut state, &id, |raw| {
            raw["realm_non_active_users"] = serde_json::json!([
                {"user_id": 1, "full_name": "Old name"},
                {"user_id": 2, "full_name": "Gone"},
                {"user_id": 3, "full_name": "Gone bot", "is_bot": true}
            ]);
            raw["cross_realm_bots"] = serde_json::json!([
                {"user_id": 1, "full_name": "Wrong bot"},
                {"user_id": 4, "full_name": "Notification Bot"}
            ]);
            raw["realm_users"] = serde_json::json!([{"user_id": 1, "full_name": "Me"}]);
        })?;
        assert_eq!(user(&state, 1), Some(("Me", false, true)));
        assert_eq!(user(&state, 2), Some(("Gone", false, false)));
        assert_eq!(user(&state, 3), Some(("Gone bot", true, false)));
        assert_eq!(user(&state, 4), Some(("Notification Bot", true, false)));

        // Without `realm_users` the lists only add to what is known.
        queue_reset(&mut state, &id, |raw| {
            raw["realm_users"] = serde_json::Value::Null;
            raw["cross_realm_bots"] = serde_json::Value::Null;
            raw["realm_non_active_users"] = serde_json::json!([
                {"user_id": 1, "full_name": "Stale"},
                {"user_id": 2, "full_name": "Gone, renamed"},
                {"user_id": 5, "full_name": "Also gone"}
            ]);
        })?;
        assert_eq!(user(&state, 1), Some(("Me", false, true)));
        assert_eq!(user(&state, 2), Some(("Gone, renamed", false, false)));
        assert_eq!(user(&state, 4), Some(("Notification Bot", true, false)));
        assert_eq!(user(&state, 5), Some(("Also gone", false, false)));

        // With it, users the server no longer lists are dropped.
        queue_reset(&mut state, &id, |raw| {
            raw["realm_non_active_users"] = serde_json::json!([]);
            raw["cross_realm_bots"] = serde_json::Value::Null;
            raw["realm_users"] = serde_json::json!([{"user_id": 1, "full_name": "Me"}]);
        })?;
        assert_eq!(acct(&state).users.len(), 1);
        Ok(())
    }

    #[test]
    fn register_merges_channels_the_user_is_not_in() -> Result<(), serde_json::Error> {
        let (mut state, id) = app();
        for (channel, topic) in [(1, "kept"), (2, "left"), (3, "never")] {
            acct_mut(&mut state).note_topic(ChannelId(channel), topic, MessageId(5));
        }
        queue_reset(&mut state, &id, |raw| {
            raw["never_subscribed"] = serde_json::json!([
                {"stream_id": 1, "name": "stale"},
                {"stream_id": 2, "name": "stale"},
                {"stream_id": 3, "name": "never", "is_muted": true, "pin_to_top": true}
            ]);
            raw["unsubscribed"] = serde_json::json!([
                {"stream_id": 1, "name": "stale"},
                {"stream_id": 2, "name": "left", "is_muted": true, "pin_to_top": true}
            ]);
            raw["subscriptions"] = serde_json::json!([
                {"stream_id": 1, "name": "joined", "is_muted": true, "pin_to_top": true}
            ]);
        })?;
        assert_eq!(channel(&state, 1), Some(("joined", true, true, true)));
        assert_eq!(channel(&state, 2), Some(("left", false, true, false)));
        assert_eq!(channel(&state, 3), Some(("never", false, false, false)));
        let topics: Vec<u64> = acct(&state).topics.keys().map(|c| c.0).collect();
        assert_eq!(topics, [1]);
        assert_eq!(acct(&state).unread.muted_channels(), [ChannelId(1)]);

        // Without `subscriptions` the lists only add to what is known.
        queue_reset(&mut state, &id, |raw| {
            raw["subscriptions"] = serde_json::Value::Null;
            raw["never_subscribed"] = serde_json::Value::Null;
            raw["unsubscribed"] = serde_json::json!([
                {"stream_id": 1, "name": "stale"},
                {"stream_id": 4, "name": "also left", "is_muted": true}
            ]);
        })?;
        assert_eq!(channel(&state, 1), Some(("joined", true, true, true)));
        assert_eq!(channel(&state, 3), Some(("never", false, false, false)));
        assert_eq!(channel(&state, 4), Some(("also left", false, true, false)));
        assert_eq!(acct(&state).unread.muted_channels(), [ChannelId(1)]);
        assert!(acct(&state).topics.contains_key(&ChannelId(1)));
        Ok(())
    }

    #[test]
    fn deactivated_emoji_resolve_but_are_not_offered() -> Result<(), serde_json::Error> {
        let (mut state, id) = app();
        queue_reset(&mut state, &id, |raw| {
            raw["realm_emoji"] = serde_json::json!({
                "1": {"id": "1", "name": "party", "source_url": "/e/1.png", "deactivated": true},
                "2": {"id": "2", "name": "party", "source_url": "/e/2.png"},
                "3": {"id": "3", "name": "gone", "source_url": "https://cdn.zune.test/3.png",
                      "deactivated": true},
                "4": {"id": "4", "name": "bad", "source_url": "http://cdn.zune.test/4.png"}
            });
        })?;
        let a = acct(&state);
        let active: Vec<&str> = a.active_custom_emoji().map(|e| e.id.as_str()).collect();
        assert_eq!(active, ["4", "2"]);
        let url = |code: &str, name: &str| a.resolve_custom_emoji_url("realm_emoji", code, name);
        let first = "https://chat.zune.test/e/1.png";
        let second = "https://chat.zune.test/e/2.png";
        let third = "https://cdn.zune.test/3.png";
        assert_eq!(url("1", "party").as_deref(), Some(first));
        assert_eq!(url("2", "gone").as_deref(), Some(second), "the ID wins");
        assert_eq!(url("99", "party").as_deref(), Some(second));
        assert_eq!(url("99", "gone").as_deref(), Some(third));
        assert_eq!(url("4", "bad"), None, "plain http is refused");
        assert_eq!(url("99", "nope"), None);
        assert_eq!(
            a.resolve_custom_emoji_url("unicode_emoji", "1", "party"),
            None
        );
        let allowed: Vec<String> = a.allowed_custom_emoji_urls().into_iter().collect();
        assert_eq!(allowed, [third, first, second]);
        Ok(())
    }

    #[test]
    fn realm_emoji_events_update_the_list() {
        let (mut state, id) = app();
        let list = |state: &AppState| -> Vec<(String, String, bool)> {
            acct(state)
                .custom_emoji
                .iter()
                .map(|e| (e.name.clone(), e.id.clone(), e.deactivated))
                .collect()
        };
        let entry = |name: &str, id: &str, off: bool| (name.to_owned(), id.to_owned(), off);
        let emoji = |id: &str, name: &str| {
            serde_json::json!({"id": id, "name": name, "source_url": format!("/e/{id}.png"),
                               "deactivated": false, "author_id": 5, "still_url": null})
        };
        for (event_id, eid, name) in [(1, "7", "zebra"), (2, "8", "apple"), (3, "8", "apple")] {
            server(
                &mut state,
                &id,
                serde_json::json!({"id": event_id, "type": "realm_emoji", "op": "add",
                                   "emoji": emoji(eid, name)}),
            );
        }
        let added = [entry("apple", "8", false), entry("zebra", "7", false)];
        assert_eq!(list(&state), added);
        server(
            &mut state,
            &id,
            serde_json::json!({"id": 4, "type": "realm_emoji", "op": "update_one",
                               "emoji_id": "8", "data": {"deactivated": true}}),
        );
        let before = [entry("apple", "8", true), entry("zebra", "7", false)];
        assert_eq!(list(&state), before);

        for bad in [
            serde_json::json!({"op": "add"}),
            serde_json::json!({"op": "add", "emoji": {"id": 9}}),
            serde_json::json!({"op": "add", "emoji": "x"}),
            serde_json::json!({"op": "update"}),
            serde_json::json!({"op": "update", "realm_emoji": [1, 2]}),
            serde_json::json!({"op": "update_one", "emoji_id": "8"}),
            serde_json::json!({"op": "update_one", "emoji_id": 8, "data": {"deactivated": false}}),
            serde_json::json!({"op": "update_one", "emoji_id": "8", "data": {"deactivated": 0}}),
            serde_json::json!({"op": "update_one", "emoji_id": "99",
                               "data": {"deactivated": true}}),
            serde_json::json!({"op": "future"}),
            serde_json::json!({}),
        ] {
            let mut event = bad;
            event["id"] = 5.into();
            event["type"] = "realm_emoji".into();
            let fx = server(&mut state, &id, event.clone());
            assert!(fx.is_empty(), "{event}");
            assert_eq!(list(&state), before, "{event}");
        }

        // The whole-set form replaces the list; an unreadable emoji keeps its old entry.
        server(
            &mut state,
            &id,
            serde_json::json!({"id": 6, "type": "realm_emoji", "op": "update", "realm_emoji": {
                "8": {"id": "8"}, "10": emoji("10", "middle"), "11": 3}}),
        );
        assert_eq!(
            list(&state),
            [entry("apple", "8", true), entry("middle", "10", false)]
        );
    }

    #[test]
    fn learning_names_never_overwrites_known_entries() -> Result<(), serde_json::Error> {
        let (mut state, _) = app();
        subscribe_general(&mut state);
        let a = acct_mut(&mut state);
        let me = crate::UserSummary {
            id: UserId(1),
            full_name: "Me".to_owned(),
            is_bot: false,
            is_active: true,
            avatar_url: None,
        };
        a.users.insert(UserId(1), me);
        let mut raw = channel_msg(1, "t");
        raw["display_recipient"] = "renamed".into();
        let known: MessageDto = serde_json::from_value(raw.clone())?;
        assert!(a.learn_names_from_message(&known), "the sender is new");
        assert!(!a.learn_names_from_message(&known));
        raw["stream_id"] = 40.into();
        assert!(a.learn_names_from_message(&serde_json::from_value(raw.clone())?));
        for (stream_id, name) in [(serde_json::json!(41), ""), (serde_json::Value::Null, "x")] {
            raw["stream_id"] = stream_id;
            raw["display_recipient"] = name.into();
            assert!(!a.learn_names_from_message(&serde_json::from_value(raw.clone())?));
        }
        let dm: MessageDto = serde_json::from_value(serde_json::json!({
            "id": 2, "sender_id": 6, "sender_full_name": "", "type": "private",
            "display_recipient": [
                {"id": 1, "full_name": "Not me"},
                {"id": 5, "full_name": "Five"},
                {"id": 6, "full_name": ""}
            ],
            "content": "", "timestamp": 1
        }))?;
        assert!(a.learn_names_from_message(&dm));
        assert!(!a.learn_names_from_message(&dm));

        assert_eq!(channel(&state, 9), Some(("general", true, false, false)));
        assert_eq!(channel(&state, 40), Some(("renamed", false, false, false)));
        assert_eq!(acct(&state).channels.len(), 2);
        assert_eq!(user(&state, 1), Some(("Me", false, true)));
        assert_eq!(user(&state, 2), Some(("Two", false, false)));
        assert_eq!(user(&state, 5), Some(("Five", false, false)));
        assert_eq!(user(&state, 6), None);
        Ok(())
    }

    #[test]
    fn events_history_and_feeds_teach_names() -> Result<(), serde_json::Error> {
        let (mut state, id) = app();
        let msg = |mid: u64, channel: u64, name: &str, sender: u64| {
            let mut raw = channel_msg(mid, "t");
            raw["stream_id"] = channel.into();
            raw["display_recipient"] = name.into();
            raw["sender_id"] = sender.into();
            raw["sender_full_name"] = format!("User {sender}").into();
            raw
        };
        server(
            &mut state,
            &id,
            serde_json::json!({"id": 1, "type": "message", "flags": ["read"],
                               "message": msg(1, 50, "live", 60)}),
        );
        let conv = ConversationKey::channel_topic(ChannelId(51), "t");
        reduce(
            &mut state,
            history(&id, &conv, vec![msg(2, 51, "old", 61)])?,
        );
        ui(&mut state, UiAction::OpenView(ActiveView::CombinedFeed));
        reduce(
            &mut state,
            ModelInput::Response {
                account: id,
                response: AccountResponse::FeedLoaded {
                    view: ActiveView::CombinedFeed,
                    generation: 1,
                    messages: dtos(vec![msg(3, 52, "feed", 62)])?,
                    found_oldest: true,
                    found_newest: true,
                },
            },
        );
        for (c, name, u, full_name) in [
            (50, "live", 60, "User 60"),
            (51, "old", 61, "User 61"),
            (52, "feed", 62, "User 62"),
        ] {
            assert_eq!(channel(&state, c), Some((name, false, false, false)));
            assert_eq!(user(&state, u), Some((full_name, false, false)));
        }
        Ok(())
    }

    #[test]
    fn m3_model_input_debug_hides_content_filenames_and_urls() {
        let id = AccountId("acct-1".to_owned());
        let shown = format!(
            "{:?}",
            ModelInput::Response {
                account: id.clone(),
                response: AccountResponse::RawMessageLoaded {
                    message_id: MessageId(5),
                    result: Ok("secret plan".to_owned()),
                },
            }
        );
        assert!(!shown.contains("secret"), "{shown}");
        assert!(shown.contains("raw_content_len: 11"), "{shown}");

        let shown = format!(
            "{:?}",
            ModelInput::FileUploaded {
                account: id.clone(),
                key: DraftKey::NewTopic {
                    channel_id: ChannelId(9),
                },
                filename: "payroll.pdf".to_owned(),
                result: Ok("/user_uploads/1/ab/payroll.pdf".to_owned()),
            }
        );
        assert!(!shown.contains("payroll"), "{shown}");
        assert!(shown.contains("filename_len: 11"), "{shown}");
        assert!(shown.contains("url_len: 30"), "{shown}");

        let shown = format!(
            "{:?}",
            ModelInput::FileUploaded {
                account: id,
                key: DraftKey::NewTopic {
                    channel_id: ChannelId(9),
                },
                filename: "payroll.pdf".to_owned(),
                result: Err("File too large".to_owned()),
            }
        );
        assert!(shown.contains("File too large"), "{shown}");
        assert!(!shown.contains("payroll"), "{shown}");

        let shown = format!(
            "{:?}",
            EditMessageState {
                message_id: MessageId(5),
                loading: false,
                loaded: true,
                saving: true,
                content: DraftText("secret edit".to_owned()),
                error: Some("secret error".to_owned()),
            }
        );
        assert!(!shown.contains("secret"), "{shown}");
        assert!(shown.contains("has_error: true"), "{shown}");
    }

    fn dtos(messages: Vec<serde_json::Value>) -> Result<Vec<MessageDto>, serde_json::Error> {
        messages.into_iter().map(serde_json::from_value).collect()
    }

    fn feed_ids(state: &AppState) -> Vec<u64> {
        acct(state).feed_messages.iter().map(|m| m.id.0).collect()
    }

    fn fetch_feeds(fx: &[Effect]) -> Vec<(ActiveView, Vec<NarrowTerm>)> {
        fx.iter()
            .filter_map(|e| match e {
                Effect::Request {
                    request: AccountRequest::FetchFeed { view, query, .. },
                    ..
                } => Some((view.clone(), query.narrow.clone())),
                _ => None,
            })
            .collect()
    }

    fn assert_view_synced(state: &AppState) {
        let a = acct(state);
        let shown = a.active_view.as_ref().and_then(ActiveView::conversation);
        assert_eq!(a.active_conversation.as_ref(), shown);
    }

    #[test]
    fn open_view_conversation_runs_open_conversation_and_syncs_both_fields() {
        let (mut state, _) = app();
        let fx = ui(
            &mut state,
            UiAction::OpenView(ActiveView::Conversation(release())),
        );
        assert!(matches!(
            fx.as_slice(),
            [
                Effect::Request {
                    request: AccountRequest::FetchHistory { conversation, .. },
                    ..
                },
                Effect::OpenedConversation {
                    conversation: opened,
                    ..
                }
            ] if *conversation == release() && *opened == release()
        ));
        assert_eq!(
            acct(&state).active_view,
            Some(ActiveView::Conversation(release()))
        );
        assert_view_synced(&state);

        let dm = ConversationKey::direct_message([UserId(1), UserId(5)]);
        ui(&mut state, UiAction::OpenConversation(dm.clone()));
        assert_eq!(
            acct(&state).active_view,
            Some(ActiveView::Inbox { selected: Some(dm) })
        );
        assert_view_synced(&state);

        acct_mut(&mut state).feed_loading = true;
        let fx = ui(&mut state, UiAction::OpenView(ActiveView::Unread));
        assert!(fx.is_empty(), "{fx:?}");
        let a = acct(&state);
        assert_eq!(a.active_view, Some(ActiveView::Unread));
        assert!(!a.feed_loading);
        assert_eq!(a.messages.conversation, None);
        assert_view_synced(&state);
    }

    #[test]
    fn open_view_feed_variants_fetch_matching_narrows() {
        for (view, narrow) in [
            (ActiveView::CombinedFeed, vec![]),
            (ActiveView::Starred, vec![NarrowTerm::is("starred")]),
            (ActiveView::Mentions, vec![NarrowTerm::is("mentioned")]),
        ] {
            let (mut state, _) = app();
            ui(&mut state, UiAction::OpenConversation(release()));
            acct_mut(&mut state).feed_messages = vec![view_of(7)];
            let fx = ui(&mut state, UiAction::OpenView(view.clone()));
            assert_eq!(fetch_feeds(&fx), vec![(view.clone(), narrow)]);
            let Some(Effect::Request {
                request: AccountRequest::FetchFeed { query, .. },
                ..
            }) = fx.first()
            else {
                panic!("expected FetchFeed, got {fx:?}");
            };
            assert_eq!(query.anchor, Anchor::Newest);
            assert_eq!(query.num_before, HISTORY_PAGE);
            let a = acct(&state);
            assert!(a.feed_loading && a.feed_messages.is_empty() && !a.search_is_local);
            assert_eq!(a.active_view, Some(view));
            assert_view_synced(&state);
        }
    }

    fn view_of(id: u64) -> MessageView {
        view(id, &release(), "<p>x</p>")
    }

    #[test]
    fn search_goes_to_the_server_online_and_the_cache_offline() {
        let (mut state, _) = app();
        let query = "deploy is:starred".to_owned();
        let fx = ui(&mut state, UiAction::Search(query.clone()));
        let search = ActiveView::Search {
            query: query.clone(),
        };
        assert_eq!(
            fetch_feeds(&fx),
            vec![(
                search.clone(),
                vec![NarrowTerm::is("starred"), NarrowTerm::search("deploy")]
            )]
        );
        assert_eq!(acct(&state).active_view, Some(search.clone()));
        assert!(acct(&state).feed_loading);

        acct_mut(&mut state).connection = ConnectionState::Offline;
        let fx = ui(&mut state, UiAction::OpenView(search.clone()));
        assert_eq!(
            fx,
            vec![Effect::SearchLocal {
                account: acct(&state).id.clone(),
                query: query.clone(),
            }]
        );
        assert!(acct(&state).feed_loading);

        // The cache knows no email addresses.
        let fx = ui(&mut state, UiAction::Search("sender:x@y.test".to_owned()));
        assert!(fx.is_empty(), "{fx:?}");
        assert!(!acct(&state).feed_loading);

        acct_mut(&mut state).connection = ConnectionState::Connected;
        let fx = ui(&mut state, UiAction::Search("   ".to_owned()));
        assert_eq!(fetch_feeds(&fx), vec![(ActiveView::CombinedFeed, vec![])]);
        assert_eq!(acct(&state).active_view, Some(ActiveView::CombinedFeed));

        // ClearSearch only leaves a search.
        assert!(ui(&mut state, UiAction::ClearSearch).is_empty());
        assert_eq!(acct(&state).active_view, Some(ActiveView::CombinedFeed));
        ui(&mut state, UiAction::Search("x".to_owned()));
        assert!(ui(&mut state, UiAction::ClearSearch).is_empty());
        assert_eq!(acct(&state).active_view, Some(ActiveView::Unread));
        assert_view_synced(&state);
    }

    #[test]
    fn feed_loaded_drops_stale_views_and_merges_live_messages() -> Result<(), serde_json::Error> {
        let (mut state, id) = app();
        ui(&mut state, UiAction::OpenView(ActiveView::CombinedFeed));
        let page = dtos(vec![channel_msg(5, "release"), channel_msg(3, "release")])?;
        let loaded =
            |generation: u64, view: ActiveView, messages: Vec<MessageDto>| ModelInput::Response {
                account: id.clone(),
                response: AccountResponse::FeedLoaded {
                    view,
                    generation,
                    messages,
                    found_oldest: true,
                    found_newest: true,
                },
            };
        let fx = reduce(&mut state, loaded(1, ActiveView::Starred, page.clone()));
        assert!(fx.is_empty());
        assert!(acct(&state).feed_loading && feed_ids(&state).is_empty());

        // A live message lands while the page is in flight.
        server(
            &mut state,
            &id,
            serde_json::json!({
                "id": 1, "type": "message", "flags": ["read"], "message": channel_msg(9, "release")
            }),
        );
        assert_eq!(feed_ids(&state), [9]);
        let fx = reduce(
            &mut state,
            loaded(1, ActiveView::CombinedFeed, page.clone()),
        );
        assert_eq!(feed_ids(&state), [3, 5, 9]);
        assert!(!acct(&state).feed_loading && !acct(&state).search_is_local);
        assert!(
            matches!(fx.as_slice(), [Effect::PersistMessages { messages, .. }] if messages.len() == 2)
        );

        // Local results apply only to the search still on screen.
        ui(&mut state, UiAction::Search("new".to_owned()));
        let local = |query: &str| ModelInput::LocalSearchLoaded {
            account: id.clone(),
            query: query.to_owned(),
            messages: vec![view_of(40), view_of(20)],
        };
        reduce(&mut state, local("old"));
        assert!(feed_ids(&state).is_empty() && acct(&state).feed_loading);
        reduce(&mut state, local("new"));
        assert_eq!(feed_ids(&state), [20, 40]);
        assert!(acct(&state).search_is_local && !acct(&state).feed_loading);
        let search = ActiveView::Search {
            query: "new".to_owned(),
        };
        // No fetch is in flight, so a late page is dropped.
        reduce(&mut state, loaded(2, search.clone(), page.clone()));
        assert_eq!(feed_ids(&state), [20, 40]);
        // A server page fetched while local results are on screen replaces them.
        acct_mut(&mut state).feed_loading = true;
        reduce(&mut state, loaded(2, search.clone(), page.clone()));
        assert_eq!(feed_ids(&state), [3, 5]);
        assert!(!acct(&state).search_is_local && !acct(&state).feed_loading);
        // A second response for the same fetch cannot replace the applied page.
        server(
            &mut state,
            &id,
            serde_json::json!({
                "id": 2, "type": "delete_message", "message_ids": [3],
                "message_type": "stream", "stream_id": 9, "topic": "release"
            }),
        );
        reduce(&mut state, loaded(2, search, page));
        assert_eq!(feed_ids(&state), [5]);
        Ok(())
    }

    #[test]
    fn starred_page_does_not_bring_back_messages_dropped_while_loading()
    -> Result<(), serde_json::Error> {
        let (mut state, id) = app();
        acct_mut(&mut state).starred_ids = [2, 4, 6, 8].map(MessageId).into_iter().collect();
        ui(&mut state, UiAction::OpenView(ActiveView::Starred));
        server(
            &mut state,
            &id,
            serde_json::json!({"id": 1, "type": "update_message_flags", "op": "remove",
                "flag": "starred", "messages": [2], "all": false}),
        );
        server(
            &mut state,
            &id,
            serde_json::json!({"id": 2, "type": "delete_message", "message_ids": [4],
                "message_type": "stream", "stream_id": 9, "topic": "release"}),
        );
        server(
            &mut state,
            &id,
            serde_json::json!({"id": 3, "type": "update_message", "message_id": 6,
                "message_ids": [6], "flags": ["read"], "rendering_only": false}),
        );
        let page = dtos([2, 4, 6, 8].map(|m| channel_msg(m, "release")).to_vec())?;
        reduce(
            &mut state,
            ModelInput::Response {
                account: id.clone(),
                response: AccountResponse::FeedLoaded {
                    view: ActiveView::Starred,
                    generation: 1,
                    messages: page,
                    found_oldest: true,
                    found_newest: true,
                },
            },
        );
        assert_eq!(feed_ids(&state), [8]);
        assert!(acct(&state).feed_dropped.is_empty());
        assert_eq!(
            acct(&state)
                .starred_ids
                .iter()
                .map(|m| m.0)
                .collect::<Vec<_>>(),
            [8]
        );

        // Once loaded, a flags update without `starred` removes the message directly.
        server(
            &mut state,
            &id,
            serde_json::json!({"id": 4, "type": "update_message", "message_id": 8,
                "message_ids": [8], "flags": ["read"], "rendering_only": false}),
        );
        assert!(feed_ids(&state).is_empty());
        assert!(acct(&state).feed_dropped.is_empty());
        Ok(())
    }

    #[test]
    fn feed_is_capped_to_the_newest_messages() {
        let (mut state, _) = app();
        let a = acct_mut(&mut state);
        a.set_feed(
            (0..MESSAGE_WINDOW_CAPACITY as u64 + 10)
                .rev()
                .map(view_of)
                .collect(),
        );
        assert_eq!(a.feed_messages.len(), MESSAGE_WINDOW_CAPACITY);
        assert_eq!(a.feed_messages.first().map(|m| m.id), Some(MessageId(10)));
        a.feed_upsert(view_of(10_000));
        assert_eq!(a.feed_messages.len(), MESSAGE_WINDOW_CAPACITY);
        assert_eq!(a.feed_messages.first().map(|m| m.id), Some(MessageId(11)));
        assert_eq!(
            a.feed_messages.last().map(|m| m.id),
            Some(MessageId(10_000))
        );
    }

    #[test]
    fn combined_feed_paginates_and_preserves_older_conversations() -> Result<(), serde_json::Error>
    {
        let (mut state, id) = app();
        let fx = ui(&mut state, UiAction::OpenView(ActiveView::CombinedFeed));
        assert_eq!(fetch_feeds(&fx), vec![(ActiveView::CombinedFeed, vec![])]);

        // Initial page with 20 messages from a busy Topic, not at oldest yet.
        let mut first_page = dtos((501..=520).map(|mid| channel_msg(mid, "busy")).collect())?;
        first_page.sort_by_key(|m| m.id);
        let gen1 = acct(&state).feed_generation;
        reduce(
            &mut state,
            ModelInput::Response {
                account: id.clone(),
                response: AccountResponse::FeedLoaded {
                    view: ActiveView::CombinedFeed,
                    generation: gen1,
                    messages: first_page,
                    found_oldest: false,
                    found_newest: true,
                },
            },
        );
        assert_eq!(acct(&state).feed_oldest_id, Some(MessageId(501)));
        assert!(!acct(&state).feed_found_oldest);
        assert!(!acct(&state).feed_loading);

        // Request an older page; duplicate requests while in flight are ignored.
        let fx = ui(&mut state, UiAction::LoadOlderFeed);
        assert!(acct(&state).feed_loading_older);
        assert_eq!(fx.len(), 1);
        let Some(Effect::Request {
            request: AccountRequest::FetchFeed { query, .. },
            ..
        }) = fx.first()
        else {
            panic!("expected FetchFeed for LoadOlderFeed, got {fx:?}");
        };
        assert_eq!(query.anchor, Anchor::Message(501));
        assert!(!query.include_anchor);
        assert_eq!(query.num_before, COMBINED_FEED_OLDER_PAGE);
        assert!(ui(&mut state, UiAction::LoadOlderFeed).is_empty());

        // A planned queue replacement aborts the in-flight page fetch without restarting the
        // feed, so it must clear feed_loading_older and let the user retry.
        let planned = QueueReset {
            account: id.clone(),
            register: fixture_register(|_| {})?,
            planned_replacement: true,
        };
        reduce(&mut state, ModelInput::QueueReset(planned));
        assert!(!acct(&state).feed_loading_older);
        assert_eq!(acct(&state).feed_messages.len(), 20);
        let fx = ui(&mut state, UiAction::LoadOlderFeed);
        let Some(Effect::Request {
            request: AccountRequest::FetchFeed { generation, .. },
            ..
        }) = fx.first()
        else {
            panic!("expected retry FetchFeed after planned QueueReset, got {fx:?}");
        };

        // A failed older-page request keeps loaded rows and allows retry.
        let gen_failed = *generation;
        reduce(
            &mut state,
            ModelInput::Response {
                account: id.clone(),
                response: AccountResponse::FeedFailed {
                    view: ActiveView::CombinedFeed,
                    generation: gen_failed,
                    error: "timeout".to_owned(),
                },
            },
        );
        assert!(!acct(&state).feed_loading_older);
        assert!(acct(&state).feed_error.is_none());
        assert_eq!(acct(&state).feed_messages.len(), 20);

        // Retry succeeds and loads a quiet Conversation plus many busy duplicates.
        let fx = ui(&mut state, UiAction::LoadOlderFeed);
        let Some(Effect::Request {
            request: AccountRequest::FetchFeed { generation, .. },
            ..
        }) = fx.first()
        else {
            panic!("expected retry FetchFeed, got {fx:?}");
        };
        let gen2 = *generation;
        let mut older_raw = vec![channel_msg(10, "quiet")];
        older_raw.extend((11..=450).map(|mid| channel_msg(mid, "busy")));
        let older_page = dtos(older_raw)?;
        reduce(
            &mut state,
            ModelInput::Response {
                account: id.clone(),
                response: AccountResponse::FeedLoaded {
                    view: ActiveView::CombinedFeed,
                    generation: gen2,
                    messages: older_page,
                    found_oldest: false,
                    found_newest: false,
                },
            },
        );
        let a = acct(&state);
        assert!(!a.feed_loading_older);
        assert_eq!(a.feed_oldest_id, Some(MessageId(10)));
        assert_eq!(a.feed_messages.len(), MESSAGE_WINDOW_CAPACITY);
        assert!(
            a.feed_messages.iter().any(|m| m.id == MessageId(10)),
            "quiet Conversation's sole post must not be pruned by busy duplicates"
        );

        // A live message in the busy Topic still keeps the quiet Conversation's sole post.
        let live_msg = view_of(600);
        acct_mut(&mut state).feed_upsert(live_msg);
        assert_eq!(acct(&state).feed_messages.len(), MESSAGE_WINDOW_CAPACITY);
        assert!(
            acct(&state)
                .feed_messages
                .iter()
                .any(|m| m.id == MessageId(10))
        );

        // Reaching the oldest message stops further pagination.
        let fx = ui(&mut state, UiAction::LoadOlderFeed);
        let Some(Effect::Request {
            request: AccountRequest::FetchFeed {
                query, generation, ..
            },
            ..
        }) = fx.first()
        else {
            panic!("expected final FetchFeed, got {fx:?}");
        };
        assert_eq!(query.anchor, Anchor::Message(10));
        let gen3 = *generation;
        reduce(
            &mut state,
            ModelInput::Response {
                account: id,
                response: AccountResponse::FeedLoaded {
                    view: ActiveView::CombinedFeed,
                    generation: gen3,
                    messages: vec![],
                    found_oldest: true,
                    found_newest: false,
                },
            },
        );
        assert!(acct(&state).feed_found_oldest);
        assert!(ui(&mut state, UiAction::LoadOlderFeed).is_empty());
        Ok(())
    }

    #[test]
    fn live_events_reach_the_feed() -> Result<(), serde_json::Error> {
        let (mut state, id) = app();
        ui(&mut state, UiAction::OpenView(ActiveView::Mentions));
        let msg = |mid: u64, flags: &[&str]| {
            serde_json::json!({"id": 1, "type": "message", "flags": flags,
                "message": channel_msg(mid, "release")})
        };
        server(&mut state, &id, msg(1, &["mentioned"]));
        server(&mut state, &id, msg(2, &[]));
        server(&mut state, &id, msg(3, &["stream_wildcard_mentioned"]));
        assert_eq!(feed_ids(&state), [1, 3]);

        server(
            &mut state,
            &id,
            serde_json::json!({"id": 2, "type": "update_message",
            "message_id": 1, "message_ids": [1], "rendered_content": "<p>edited</p>",
            "edit_timestamp": 50, "rendering_only": false}),
        );
        server(
            &mut state,
            &id,
            serde_json::json!({"id": 3, "type": "reaction", "op": "add",
            "message_id": 1, "user_id": 4, "emoji_name": "x", "emoji_code": "1f44d",
            "reaction_type": "unicode_emoji"}),
        );
        server(
            &mut state,
            &id,
            serde_json::json!({"id": 4, "type": "update_message_flags",
            "op": "add", "flag": "read", "messages": [1], "all": false}),
        );
        let first = acct(&state).feed_get(MessageId(1)).cloned();
        let Some(first) = first else {
            panic!("message 1 left the feed");
        };
        assert_eq!(first.body.plain_text(), "edited");
        assert_eq!(first.last_edit_timestamp, Some(50));
        assert_eq!(first.reactions.len(), 1);
        assert!(first.has_flag("read"));

        server(
            &mut state,
            &id,
            serde_json::json!({"id": 5, "type": "delete_message",
            "message_ids": [3], "message_type": "stream", "stream_id": 9, "topic": "release"}),
        );
        assert_eq!(feed_ids(&state), [1]);

        // Starred view: unstarring removes the message, starring adds it, and the starred
        // set follows both.
        ui(&mut state, UiAction::OpenView(ActiveView::Starred));
        server(&mut state, &id, msg(7, &["starred"]));
        server(&mut state, &id, msg(8, &[]));
        assert_eq!(feed_ids(&state), [7]);
        assert!(acct(&state).starred_ids.contains(&MessageId(7)));
        server(
            &mut state,
            &id,
            serde_json::json!({"id": 6, "type": "update_message_flags",
            "op": "remove", "flag": "starred", "messages": [7], "all": false}),
        );
        assert!(feed_ids(&state).is_empty());
        assert!(acct(&state).starred_ids.is_empty());
        server(
            &mut state,
            &id,
            serde_json::json!({"id": 7, "type": "update_message_flags",
            "op": "add", "flag": "starred", "messages": [8], "all": false}),
        );
        assert!(acct(&state).starred_ids.contains(&MessageId(8)));
        Ok(())
    }

    #[test]
    fn register_loads_starred_and_queue_reset_refetches_the_feed() -> Result<(), serde_json::Error>
    {
        let (mut state, id) = app();
        ui(&mut state, UiAction::OpenView(ActiveView::Starred));
        acct_mut(&mut state).feed_loading = false;
        let register = fixture_register(|raw| raw["starred_messages"] = serde_json::json!([4, 2]))?;
        let fx = reduce(
            &mut state,
            ModelInput::QueueReset(QueueReset {
                account: id,
                register,
                planned_replacement: false,
            }),
        );
        assert_eq!(
            acct(&state)
                .starred_ids
                .iter()
                .map(|m| m.0)
                .collect::<Vec<_>>(),
            [2, 4]
        );
        assert_eq!(
            fetch_feeds(&fx),
            vec![(ActiveView::Starred, vec![NarrowTerm::is("starred")])]
        );
        assert!(acct(&state).feed_loading);
        Ok(())
    }

    #[test]
    fn toggle_star_flips_membership_and_the_open_copies() -> Result<(), serde_json::Error> {
        let (mut state, id) = app();
        ui(&mut state, UiAction::OpenConversation(release()));
        reduce(
            &mut state,
            history(&id, &release(), vec![channel_msg(5, "release")])?,
        );
        acct_mut(&mut state).feed_messages = vec![view_of(5)];
        acct_mut(&mut state).starred_ids.insert(MessageId(5));

        let fx = ui(&mut state, UiAction::ToggleStar(MessageId(5)));
        assert_eq!(
            fx,
            vec![Effect::Request {
                account: id.clone(),
                request: AccountRequest::MarkFlags {
                    message_ids: vec![MessageId(5)],
                    op: FlagOp::Remove,
                    flag: "starred".to_owned(),
                },
            }]
        );
        assert!(acct(&state).starred_ids.is_empty());
        let fx = ui(&mut state, UiAction::ToggleStar(MessageId(5)));
        assert!(matches!(
            fx.as_slice(),
            [Effect::Request {
                request: AccountRequest::MarkFlags {
                    op: FlagOp::Add,
                    ..
                },
                ..
            }]
        ));
        assert!(window(&state)[0].has_flag("starred"));
        assert!(acct(&state).feed_messages[0].has_flag("starred"));

        acct_mut(&mut state).connection = ConnectionState::Offline;
        assert!(ui(&mut state, UiAction::ToggleStar(MessageId(5))).is_empty());
        assert!(acct(&state).write_error.is_some());
        assert!(acct(&state).starred_ids.contains(&MessageId(5)));
        Ok(())
    }

    #[test]
    fn mark_messages_read_sends_only_unread_ids() -> Result<(), serde_json::Error> {
        let (mut state, id) = app();
        ui(&mut state, UiAction::OpenConversation(release()));
        for mid in [1, 2] {
            server(
                &mut state,
                &id,
                serde_json::json!({"id": mid, "type": "message",
                "flags": [], "message": channel_msg(mid, "release")}),
            );
        }
        acct_mut(&mut state).feed_messages = vec![view_of(2)];
        let fx = ui(
            &mut state,
            UiAction::MarkMessagesRead(vec![MessageId(2), MessageId(99), MessageId(2)]),
        );
        assert!(fx.contains(&Effect::Request {
            account: id,
            request: AccountRequest::MarkFlags {
                message_ids: vec![MessageId(2)],
                op: FlagOp::Add,
                flag: "read".to_owned(),
            },
        }));
        assert_eq!(acct(&state).unread.unread_message_ids(), [MessageId(1)]);
        assert!(
            acct(&state)
                .messages
                .get(MessageId(2))
                .is_some_and(|m| m.has_flag("read"))
        );
        assert!(acct(&state).feed_messages[0].has_flag("read"));
        assert!(ui(&mut state, UiAction::MarkMessagesRead(vec![MessageId(2)])).is_empty());
        Ok(())
    }

    fn topic_with_read_messages() -> Result<(AppState, AccountId), serde_json::Error> {
        let (mut state, id) = app();
        let release = ConversationKey::channel_topic(ChannelId(9), "release");
        ui(&mut state, UiAction::OpenConversation(release));
        for event in [1, 2] {
            reduce(
                &mut state,
                ModelInput::Server(id.clone(), message_event(event, &["read"])?),
            );
        }
        Ok((state, id))
    }

    #[test]
    fn mark_unread_covers_the_conversation_from_that_message_on() -> Result<(), serde_json::Error> {
        let (mut state, id) = topic_with_read_messages()?;
        assert!(ui(&mut state, UiAction::MarkUnreadFrom(MessageId(999))).is_empty());

        acct_mut(&mut state).connection = ConnectionState::Offline;
        assert!(ui(&mut state, UiAction::MarkUnreadFrom(MessageId(102))).is_empty());
        assert!(acct(&state).write_error.is_some());
        assert!(!acct(&state).keeps_unread_until_view_changes);

        acct_mut(&mut state).connection = ConnectionState::Connected;
        assert_eq!(
            ui(&mut state, UiAction::MarkUnreadFrom(MessageId(102))),
            [Effect::Request {
                account: id,
                request: AccountRequest::MarkFlagsForNarrow {
                    message_ids: vec![MessageId(102)],
                    request: FlagsForNarrowRequest {
                        anchor: Anchor::Message(102),
                        include_anchor: true,
                        num_before: 0,
                        num_after: 5000,
                        narrow: vec![NarrowTerm::channel(9), NarrowTerm::topic("release")],
                        op: FlagOp::Remove,
                        flag: "read".to_owned(),
                    },
                },
            }]
        );
        Ok(())
    }

    #[test]
    fn messages_marked_unread_stay_unread_on_screen_until_the_view_changes()
    -> Result<(), serde_json::Error> {
        let seen = || UiAction::MarkMessagesRead(vec![MessageId(102)]);
        let release = ConversationKey::channel_topic(ChannelId(9), "release");
        let refused = |id: &AccountId| ModelInput::Response {
            account: id.clone(),
            response: AccountResponse::FlagsUpdated {
                message_ids: vec![MessageId(102)],
                flag: "read".to_owned(),
                op: FlagOp::Remove,
                result: Err("refused".to_owned()),
            },
        };
        for ends in ["open", "view", "mark read", "refused"] {
            let (mut state, id) = topic_with_read_messages()?;
            ui(&mut state, UiAction::MarkUnreadFrom(MessageId(102)));
            acct_mut(&mut state)
                .unread
                .add_message(MessageId(102), &release);
            assert!(ui(&mut state, seen()).is_empty(), "{ends}");
            assert!(acct(&state).unread.is_unread(MessageId(102)), "{ends}");

            match ends {
                "open" => drop(ui(&mut state, UiAction::OpenConversation(release.clone()))),
                "view" => drop(ui(&mut state, UiAction::OpenView(ActiveView::CombinedFeed))),
                "mark read" => {
                    ui(&mut state, UiAction::MarkConversationRead(release.clone()));
                    acct_mut(&mut state)
                        .unread
                        .add_message(MessageId(102), &release);
                }
                _ => {
                    reduce(&mut state, refused(&id));
                    assert_eq!(
                        acct(&state).write_error.as_ref().and_then(WriteError::text),
                        Some("refused")
                    );
                }
            }
            assert!(!ui(&mut state, seen()).is_empty(), "{ends}");
            assert!(!acct(&state).unread.is_unread(MessageId(102)), "{ends}");
        }
        Ok(())
    }

    #[test]
    fn a_reminder_needs_a_server_that_has_them_and_a_connection() {
        let (mut state, id) = app();
        let remind = || UiAction::CreateReminder {
            message_id: MessageId(5),
            deliver_at: 1_800_000_000,
        };
        acct_mut(&mut state).feature_level = 380;
        assert!(ui(&mut state, remind()).is_empty());

        acct_mut(&mut state).feature_level = 381;
        assert_eq!(
            ui(&mut state, remind()),
            [Effect::Request {
                account: id.clone(),
                request: AccountRequest::CreateReminder {
                    message_id: MessageId(5),
                    deliver_at: 1_800_000_000,
                },
            }]
        );
        let finished = |result| ModelInput::Response {
            account: id.clone(),
            response: AccountResponse::ReminderCreated {
                deliver_at: 1_800_000_000,
                result,
            },
        };
        reduce(&mut state, finished(Err("too soon".to_owned())));
        assert_eq!(
            acct(&state).write_error.as_ref().and_then(WriteError::text),
            Some("too soon")
        );
        assert_eq!(acct(&state).reminder_set_for, None);

        reduce(&mut state, finished(Ok(())));
        assert_eq!(acct(&state).reminder_set_for, Some(1_800_000_000));
        ui(&mut state, UiAction::DismissReminderNotice);
        assert_eq!(acct(&state).reminder_set_for, None);
        reduce(&mut state, finished(Ok(())));
        ui(&mut state, UiAction::OpenView(ActiveView::Unread));
        assert_eq!(acct(&state).reminder_set_for, None);

        acct_mut(&mut state).connection = ConnectionState::Offline;
        assert!(ui(&mut state, remind()).is_empty());
        assert!(acct(&state).write_error.is_some());
    }

    #[test]
    fn mark_channel_read_covers_muted_topics_and_uses_the_narrow_endpoint() {
        let (mut state, id) = app();
        let a = acct_mut(&mut state);
        a.unread
            .add_channel_message(MessageId(1), ChannelId(9), "a");
        a.unread
            .add_channel_message(MessageId(2), ChannelId(9), "muted");
        a.unread
            .set_topic_policy(ChannelId(9), "muted", VisibilityPolicy::Muted);
        a.unread
            .add_channel_message(MessageId(3), ChannelId(10), "a");

        acct_mut(&mut state).connection = ConnectionState::Offline;
        assert!(ui(&mut state, UiAction::MarkChannelRead(ChannelId(9))).is_empty());
        assert_eq!(acct(&state).unread.unread_message_ids().len(), 3);
        assert!(acct(&state).write_error.is_some());

        acct_mut(&mut state).connection = ConnectionState::Connected;
        let fx = ui(&mut state, UiAction::MarkChannelRead(ChannelId(9)));
        assert_eq!(acct(&state).unread.unread_message_ids(), [MessageId(3)]);
        let request = fx.iter().find_map(|e| match e {
            Effect::Request {
                account,
                request:
                    AccountRequest::MarkFlagsForNarrow {
                        message_ids,
                        request,
                    },
            } if *account == id && message_ids[..] == [MessageId(1), MessageId(2)] => Some(request),
            _ => None,
        });
        assert_eq!(
            request,
            Some(&FlagsForNarrowRequest {
                anchor: Anchor::Oldest,
                include_anchor: true,
                num_before: 0,
                num_after: 5000,
                narrow: vec![NarrowTerm::channel(9), NarrowTerm::is("unread")],
                op: FlagOp::Add,
                flag: "read".to_owned(),
            })
        );
        assert!(fx.contains(&Effect::SetTrayBadge { count: 1 }));
    }

    #[test]
    fn auto_mark_read_setting_persists_and_loads() {
        let (mut state, id) = app();
        assert!(acct(&state).auto_mark_read);
        let fx = ui(&mut state, UiAction::SetAutoMarkRead(false));
        assert_eq!(
            fx,
            vec![Effect::PersistAutoMarkRead {
                account: id.clone(),
                enabled: false,
            }]
        );
        assert!(!acct(&state).auto_mark_read);
        reduce(
            &mut state,
            ModelInput::AutoMarkReadLoaded {
                account: id,
                enabled: true,
            },
        );
        assert!(acct(&state).auto_mark_read);
    }

    #[test]
    fn write_results_report_failures() {
        let (mut state, id) = app();
        reduce(
            &mut state,
            ModelInput::Response {
                account: id.clone(),
                response: AccountResponse::SubmessagePosted {
                    message_id: MessageId(1),
                    result: Ok(()),
                },
            },
        );
        assert_eq!(acct(&state).write_error, None);
        reduce(
            &mut state,
            ModelInput::Response {
                account: id.clone(),
                response: AccountResponse::SubmessagePosted {
                    message_id: MessageId(1),
                    result: Err("poll closed".to_owned()),
                },
            },
        );
        assert_eq!(
            acct(&state).write_error.as_ref().and_then(WriteError::text),
            Some("poll closed")
        );
        reduce(
            &mut state,
            ModelInput::Response {
                account: id,
                response: AccountResponse::FlagsUpdated {
                    message_ids: Vec::new(),
                    flag: "read".to_owned(),
                    op: FlagOp::Add,
                    result: Err("rate limited".to_owned()),
                },
            },
        );
        assert_eq!(
            acct(&state).write_error.as_ref().and_then(WriteError::text),
            Some("rate limited")
        );
    }

    /// Opens a Conversation holding message 1 with a widget created by user 2.
    fn widget_state(init: &str) -> Result<(AppState, AccountId), serde_json::Error> {
        let (mut state, id) = app();
        ui(&mut state, UiAction::OpenConversation(release()));
        let mut msg = channel_msg(1, "release");
        msg["submessages"] = serde_json::json!([{"id": 1, "message_id": 1, "sender_id": 2,
            "msg_type": "widget", "content": init}]);
        reduce(&mut state, history(&id, &release(), vec![msg])?);
        Ok((state, id))
    }

    /// The single `PostSubmessage` in `fx`, echoed back as the server would, as user 1.
    fn echo_submessage(
        state: &mut AppState,
        id: &AccountId,
        fx: &[Effect],
        submessage_id: u64,
    ) -> serde_json::Value {
        let [
            Effect::Request {
                request:
                    AccountRequest::PostSubmessage {
                        message_id,
                        msg_type,
                        content,
                    },
                ..
            },
        ] = fx
        else {
            panic!("expected one PostSubmessage, got {fx:?}");
        };
        assert_eq!(msg_type, "widget");
        let parsed: serde_json::Value = match serde_json::from_str(content) {
            Ok(v) => v,
            Err(e) => panic!("submessage content is not JSON: {e}"),
        };
        // The content must replay the same way on its own as through the reducer.
        let mut subs = acct(state)
            .open_message(*message_id)
            .map(|m| m.submessages.clone())
            .unwrap_or_default();
        subs.push(SubmessageDto {
            id: submessage_id,
            message_id: message_id.0,
            sender_id: 1,
            msg_type: msg_type.clone(),
            content: content.clone(),
        });
        let replayed = crate::replay_submessages(&subs);
        server(
            state,
            id,
            serde_json::json!({"id": submessage_id, "type": "submessage",
            "message_id": message_id.0, "sender_id": 1, "submessage_id": submessage_id,
            "msg_type": msg_type, "content": content}),
        );
        assert_eq!(
            acct(state)
                .open_message(*message_id)
                .and_then(|m| m.widget.clone()),
            replayed
        );
        parsed
    }

    fn poll(state: &AppState) -> crate::PollView {
        match acct(state)
            .open_message(MessageId(1))
            .and_then(|m| m.widget.clone())
        {
            Some(WidgetView::Poll(p)) => p,
            other => panic!("expected a poll, got {other:?}"),
        }
    }

    fn todo(state: &AppState) -> crate::TodoView {
        match acct(state)
            .open_message(MessageId(1))
            .and_then(|m| m.widget.clone())
        {
            Some(WidgetView::Todo(t)) => t,
            other => panic!("expected a todo list, got {other:?}"),
        }
    }

    #[test]
    fn poll_votes_toggle_and_new_options_take_free_indices() -> Result<(), serde_json::Error> {
        let (mut state, id) = widget_state(
            r#"{"widget_type":"poll","extra_data":{"question":"Q","options":["a"]}}"#,
        )?;
        let vote = |key: &str| UiAction::PollVote {
            message_id: MessageId(1),
            option_key: key.to_owned(),
        };
        let fx = ui(&mut state, vote("canned,0"));
        let sent = echo_submessage(&mut state, &id, &fx, 2);
        assert_eq!(
            sent,
            serde_json::json!({"type": "vote", "key": "canned,0", "vote": 1})
        );
        assert_eq!(poll(&state).options[0].voter_ids, [UserId(1)]);

        let fx = ui(&mut state, vote("canned,0"));
        let sent = echo_submessage(&mut state, &id, &fx, 3);
        assert_eq!(sent["vote"], -1);
        assert!(poll(&state).options[0].voter_ids.is_empty());
        assert!(ui(&mut state, vote("nope")).is_empty());

        let add = |text: &str| UiAction::PollAddOption {
            message_id: MessageId(1),
            option_text: text.to_owned(),
        };
        let fx = ui(&mut state, add("  say \"hi\"\n "));
        let sent = echo_submessage(&mut state, &id, &fx, 4);
        assert_eq!(
            sent,
            serde_json::json!({"type": "new_option", "idx": 0, "option": "say \"hi\""})
        );
        let fx = ui(&mut state, add("b"));
        assert_eq!(echo_submessage(&mut state, &id, &fx, 5)["idx"], 1);
        let keys: Vec<String> = poll(&state).options.iter().map(|o| o.key.clone()).collect();
        assert_eq!(keys, ["canned,0", "1,0", "1,1"]);
        // Blank and duplicate options are not sent.
        assert!(ui(&mut state, add("   ")).is_empty());
        assert!(ui(&mut state, add("b")).is_empty());
        Ok(())
    }

    #[test]
    fn todo_tasks_add_with_free_keys_and_strike() -> Result<(), serde_json::Error> {
        let (mut state, id) = widget_state(
            r#"{"widget_type":"todo","extra_data":{"task_list_title":"T","tasks":[{"task":"x","desc":""}]}}"#,
        )?;
        let add = |task: &str, desc: &str| UiAction::TodoAddTask {
            message_id: MessageId(1),
            task: task.to_owned(),
            desc: desc.to_owned(),
        };
        let fx = ui(&mut state, add(" ship ", " by friday "));
        let sent = echo_submessage(&mut state, &id, &fx, 2);
        assert_eq!(
            sent,
            serde_json::json!({"type": "new_task", "key": 0, "task": "ship",
                "desc": "by friday", "completed": false})
        );
        let fx = ui(&mut state, add("test", ""));
        assert_eq!(echo_submessage(&mut state, &id, &fx, 3)["key"], 1);
        let keys: Vec<String> = todo(&state).tasks.iter().map(|t| t.key.clone()).collect();
        assert_eq!(keys, ["0,canned", "0,1", "1,1"]);
        assert!(ui(&mut state, add("ship", "")).is_empty());
        assert!(ui(&mut state, add("  ", "d")).is_empty());

        let strike = |key: &str| UiAction::TodoToggleTask {
            message_id: MessageId(1),
            task_key: key.to_owned(),
        };
        let fx = ui(&mut state, strike("0,1"));
        let sent = echo_submessage(&mut state, &id, &fx, 4);
        assert_eq!(sent, serde_json::json!({"type": "strike", "key": "0,1"}));
        assert!(todo(&state).tasks[1].completed);
        assert!(ui(&mut state, strike("9,9")).is_empty());
        Ok(())
    }

    #[test]
    fn widget_actions_need_a_connection_and_a_user() -> Result<(), serde_json::Error> {
        let (mut state, _) = widget_state(
            r#"{"widget_type":"poll","extra_data":{"question":"Q","options":["a"]}}"#,
        )?;
        let vote = UiAction::PollVote {
            message_id: MessageId(1),
            option_key: "canned,0".to_owned(),
        };
        acct_mut(&mut state).connection = ConnectionState::Offline;
        assert!(ui(&mut state, vote.clone()).is_empty());
        assert_eq!(
            acct(&state).write_error.as_ref().and_then(WriteError::text),
            Some(OFFLINE_WIDGET)
        );
        let a = acct_mut(&mut state);
        a.connection = ConnectionState::Connected;
        a.write_error = None;
        a.user_id = None;
        assert!(ui(&mut state, vote).is_empty());
        assert_eq!(acct(&state).write_error, None);
        Ok(())
    }

    #[test]
    fn m4_inputs_and_effects_debug_without_user_text() {
        let id = AccountId("acct-1".to_owned());
        let search = ActiveView::Search {
            query: "swordfish sender:owner@zune.test".to_owned(),
        };
        let shown = [
            format!("{:?}", UiAction::Search("swordfish".to_owned())),
            format!("{:?}", UiAction::OpenView(search.clone())),
            format!(
                "{:?}",
                UiAction::PollAddOption {
                    message_id: MessageId(1),
                    option_text: "swordfish".to_owned(),
                }
            ),
            format!(
                "{:?}",
                UiAction::TodoAddTask {
                    message_id: MessageId(1),
                    task: "swordfish".to_owned(),
                    desc: "swordfish".to_owned(),
                }
            ),
            format!(
                "{:?}",
                Effect::Request {
                    account: id.clone(),
                    request: AccountRequest::FetchFeed {
                        view: search.clone(),
                        generation: 1,
                        query: GetMessagesQuery::newest(
                            vec![
                                NarrowTerm::search("swordfish"),
                                NarrowTerm::sender_email("owner@zune.test")
                            ],
                            50,
                        ),
                    },
                }
            ),
            format!(
                "{:?}",
                Effect::SearchLocal {
                    account: id.clone(),
                    query: "swordfish".to_owned(),
                }
            ),
            format!(
                "{:?}",
                Effect::Request {
                    account: id.clone(),
                    request: AccountRequest::MarkFlagsForNarrow {
                        message_ids: Vec::new(),
                        request: FlagsForNarrowRequest {
                            anchor: Anchor::Oldest,
                            include_anchor: true,
                            num_before: 0,
                            num_after: 10,
                            narrow: vec![NarrowTerm::search("swordfish")],
                            op: FlagOp::Add,
                            flag: "read".to_owned(),
                        },
                    },
                }
            ),
            format!(
                "{:?}",
                Effect::Request {
                    account: id.clone(),
                    request: AccountRequest::PostSubmessage {
                        message_id: MessageId(1),
                        msg_type: "widget".to_owned(),
                        content: r#"{"type":"new_option","idx":0,"option":"swordfish"}"#.to_owned(),
                    },
                }
            ),
            format!(
                "{:?}",
                ModelInput::LocalSearchLoaded {
                    account: id.clone(),
                    query: "swordfish".to_owned(),
                    messages: Vec::new(),
                }
            ),
            format!(
                "{:?}",
                ModelInput::Response {
                    account: id,
                    response: AccountResponse::FeedLoaded {
                        view: search,
                        generation: 1,
                        messages: Vec::new(),
                        found_oldest: false,
                        found_newest: true,
                    },
                }
            ),
        ];
        for out in &shown {
            assert!(!out.contains("swordfish"), "{out}");
            assert!(!out.contains("owner@"), "{out}");
        }
        assert!(shown[0].contains("query_len: 9"), "{}", shown[0]);
        assert!(shown[4].contains("narrow_len: 2"), "{}", shown[4]);
        assert!(shown[7].contains("content_len:"), "{}", shown[7]);
    }

    #[test]
    fn sidebar_persistence_effects_cover_topics_policies_messages_and_emoji()
    -> Result<(), serde_json::Error> {
        let (mut state, id) = app();
        let changes = |fx: &[Effect]| -> Vec<SidebarChange> {
            fx.iter()
                .filter_map(|e| match e {
                    Effect::PersistSidebarChange { change, .. } => Some(change.clone()),
                    _ => None,
                })
                .collect()
        };

        // TopicsLoaded emits ReplaceChannelTopics.
        let fx = reduce(
            &mut state,
            ModelInput::Response {
                account: id.clone(),
                response: AccountResponse::TopicsLoaded {
                    channel_id: ChannelId(9),
                    topics: vec![TopicSummary {
                        name: "release".to_owned(),
                        max_message_id: MessageId(42),
                    }],
                },
            },
        );
        assert_eq!(
            changes(&fx),
            [SidebarChange::ReplaceChannelTopics(
                ChannelId(9),
                vec![TopicSummary {
                    name: "release".to_owned(),
                    max_message_id: MessageId(42),
                }]
            )]
        );

        // Optimistic SetTopicVisibility emits SetTopicPolicy, and failure rollback restores it.
        let fx = ui(
            &mut state,
            UiAction::SetTopicVisibility {
                channel_id: ChannelId(9),
                topic: "Release".to_owned(),
                policy: VisibilityPolicy::Followed,
            },
        );
        assert_eq!(
            changes(&fx),
            [SidebarChange::SetTopicPolicy {
                channel_id: ChannelId(9),
                topic: "Release".to_owned(),
                policy: VisibilityPolicy::Followed,
            }]
        );
        let fx = reduce(
            &mut state,
            ModelInput::Response {
                account: id.clone(),
                response: AccountResponse::TopicVisibilityUpdated {
                    channel_id: ChannelId(9),
                    topic: "Release".to_owned(),
                    previous_policy: VisibilityPolicy::None,
                    result: Err("HTTP 500".to_owned()),
                },
            },
        );
        assert_eq!(
            changes(&fx),
            [SidebarChange::SetTopicPolicy {
                channel_id: ChannelId(9),
                topic: "Release".to_owned(),
                policy: VisibilityPolicy::None,
            }]
        );

        // Message event emits newly learned user/channel and UpsertTopicMeta.
        let fx = reduce(
            &mut state,
            ModelInput::Server(
                id.clone(),
                serde_json::from_value(serde_json::json!({
                    "id": 1,
                    "type": "message",
                    "flags": ["read"],
                    "message": {
                        "id": 500,
                        "sender_id": 77,
                        "sender_full_name": "New Person",
                        "type": "stream",
                        "stream_id": 88,
                        "subject": "secret-topic",
                        "display_recipient": "secret-channel",
                        "content": "<p>hi</p>",
                        "timestamp": 1_700_000_000
                    }
                }))?,
            ),
        );
        let emitted = changes(&fx);
        assert!(
            emitted
                .iter()
                .any(|c| matches!(c, SidebarChange::UpsertChannel(ch) if ch.id == ChannelId(88)))
        );
        assert!(
            emitted
                .iter()
                .any(|c| matches!(c, SidebarChange::UpsertUser(u) if u.id == UserId(77)))
        );
        assert!(emitted.iter().any(|c| matches!(
            c,
            SidebarChange::UpsertTopicMeta(ChannelId(88), t) if t.max_message_id == MessageId(500)
        )));

        // Debug redacts topic names and emoji URLs on SidebarChange.
        let debug = format!(
            "{:?} {:?}",
            SidebarChange::SetTopicPolicy {
                channel_id: ChannelId(9),
                topic: "top-secret-topic".to_owned(),
                policy: VisibilityPolicy::Muted,
            },
            SidebarChange::UpsertCustomEmoji(CustomEmoji {
                id: "1".to_owned(),
                name: "secret_emoji".to_owned(),
                source_url: "https://chat.zune.test/secret.png".to_owned(),
                deactivated: false,
            })
        );
        assert!(!debug.contains("top-secret-topic"), "{debug}");
        assert!(!debug.contains("secret_emoji"), "{debug}");
        assert!(!debug.contains("secret.png"), "{debug}");
        Ok(())
    }

    #[test]
    fn account_signed_in_initial_and_reauth_preserve_state_without_network_reads()
    -> Result<(), serde_json::Error> {
        let a = AccountId("acct-a".to_owned());
        let b = AccountId("acct-b".to_owned());
        let register: RegisterResponse = serde_json::from_value(serde_json::json!({
            "queue_id": "q1",
            "last_event_id": -1,
            "user_id": 7,
            "realm_name": "Acme",
            "zulip_feature_level": 529,
            "subscriptions": [{"stream_id": 5, "name": "general"}]
        }))?;
        let conv = ConversationKey::channel_topic(ChannelId(5), "plans");
        let draft_key = DraftKey::Conversation(conv.clone());
        let saved_entry = OutboxEntry {
            seq: 1,
            local_id: "disk-1".to_owned(),
            idempotency_key: "key-disk-1".to_owned(),
            draft_key: draft_key.clone(),
            conversation: conv.clone(),
            body: "saved body".to_owned(),
            created_at: 100,
            state: crate::OutboxState::Queued,
            sent_at: None,
            keyed: false,
            after_id: None,
            attempts: 0,
            retry_at_ms: None,
        };

        let mut state = AppState::default();
        let fx = reduce(
            &mut state,
            ModelInput::AccountSignedIn(AccountSignedIn {
                account: a.clone(),
                realm_url: "https://chat.zune.test/".to_owned(),
                realm_icon_url: Some("/icon.png".to_owned()),
                register: Box::new(register.clone()),
                select_account: true,
                auto_mark_read: Some(false),
                drafts: vec![(draft_key.clone(), DraftText("draft text".to_owned()))],
                saved_outbox: vec![saved_entry.clone()],
            }),
        );
        assert_eq!(state.active_account.as_ref(), Some(&a));
        assert_eq!(
            fx,
            vec![
                Effect::PersistSidebarChange {
                    account: a.clone(),
                    change: SidebarChange::RequestSnapshot,
                },
                Effect::SetTrayBadge { count: 0 },
            ]
        );
        let acct = state.account(&a).ok_or_else(|| {
            serde_json::Error::io(std::io::Error::other("missing signed-in account"))
        })?;
        assert_eq!(acct.user_id, Some(UserId(7)));
        assert_eq!(acct.realm_name, "Acme");
        assert_eq!(acct.realm_icon_url.as_deref(), Some("/icon.png"));
        assert!(!acct.auto_mark_read);
        assert_eq!(
            acct.drafts.get(&draft_key).map(|d| d.0.as_str()),
            Some("draft text")
        );
        assert_eq!(acct.outbox.len(), 1);
        assert_eq!(acct.outbox[0].local_id, "disk-1");
        assert_eq!(acct.connection, ConnectionState::Connected);

        // Re-auth preserves in-memory new_topic_names, bumps draft_revision, maps in-flight
        // outbox entries via after_restart, merges disk-only entries, and leaves active_account
        // alone when select_account is false.
        state
            .accounts
            .push(AccountState::new(b.clone(), "https://other.zune.test/"));
        state.active_account = Some(b.clone());
        if let Some(acct) = state.account_mut(&a) {
            acct.new_topic_names
                .insert(ChannelId(5), "new-topic".to_owned());
            acct.outbox.push(OutboxEntry {
                seq: 2,
                local_id: "mem-2".to_owned(),
                idempotency_key: "key-mem-2".to_owned(),
                draft_key: draft_key.clone(),
                conversation: conv,
                body: "in-flight body".to_owned(),
                created_at: 101,
                state: crate::OutboxState::Sending { first: true },
                sent_at: Some(101),
                keyed: true,
                after_id: None,
                attempts: 1,
                retry_at_ms: None,
            });
        }
        let rev_before = state.account(&a).map_or(0, |a| a.draft_revision);
        let signed_in = AccountSignedIn {
            account: a.clone(),
            realm_url: "https://chat.zune.test/".to_owned(),
            realm_icon_url: Some("/secret-icon.png".to_owned()),
            register: Box::new(register),
            select_account: false,
            auto_mark_read: Some(true),
            drafts: vec![(draft_key.clone(), DraftText("secret draft".to_owned()))],
            saved_outbox: vec![saved_entry],
        };
        let dbg = format!("{signed_in:?}");
        assert!(!dbg.contains("chat.zune.test"), "{dbg}");
        assert!(!dbg.contains("secret-icon"), "{dbg}");
        assert!(!dbg.contains("secret draft"), "{dbg}");
        assert!(!dbg.contains("saved body"), "{dbg}");

        let fx = reduce(&mut state, ModelInput::AccountSignedIn(signed_in));
        assert_eq!(state.active_account.as_ref(), Some(&b));
        assert_eq!(
            fx,
            vec![Effect::PersistSidebarChange {
                account: a.clone(),
                change: SidebarChange::RequestSnapshot,
            }]
        );
        let acct = state.account(&a).ok_or_else(|| {
            serde_json::Error::io(std::io::Error::other("missing re-authed account"))
        })?;
        assert!(acct.draft_revision > rev_before);
        assert_eq!(
            acct.new_topic_names.get(&ChannelId(5)).map(String::as_str),
            Some("new-topic")
        );
        assert_eq!(acct.outbox.len(), 2);
        assert_eq!(acct.outbox[0].local_id, "disk-1");
        assert_eq!(acct.outbox[1].local_id, "mem-2");
        assert_eq!(acct.outbox[1].state, crate::OutboxState::Unconfirmed);
        Ok(())
    }

    #[test]
    fn dm_inbox_flags_persist_load_and_suppress_notifications() {
        let (mut state, id) = app();
        let dm = ConversationKey::direct_message([UserId(1), UserId(2)]);

        let fx = ui(
            &mut state,
            UiAction::SetDmPinned {
                conversation: dm.clone(),
                pinned: true,
            },
        );
        assert_eq!(fx.len(), 1);
        assert!(matches!(
            &fx[0],
            Effect::PersistDmInboxFlags { flags, .. } if flags.pinned.contains(&dm)
        ));
        assert!(
            ui(
                &mut state,
                UiAction::SetDmPinned {
                    conversation: dm.clone(),
                    pinned: true,
                },
            )
            .is_empty()
        );

        let fx = ui(
            &mut state,
            UiAction::SetDmArchived {
                conversation: dm.clone(),
                archived: true,
            },
        );
        assert!(matches!(
            &fx[0],
            Effect::PersistDmInboxFlags { flags, .. } if flags.archived.contains(&dm)
        ));

        let fx = ui(
            &mut state,
            UiAction::SetDmMuted {
                conversation: dm.clone(),
                muted: true,
            },
        );
        assert!(matches!(
            &fx[0],
            Effect::PersistDmInboxFlags { flags, .. } if flags.muted.contains(&dm)
        ));

        let fx = server(
            &mut state,
            &id,
            serde_json::json!({
                "id": 1,
                "type": "message",
                "message": {
                    "id": 500,
                    "sender_id": 2,
                    "sender_full_name": "Alice",
                    "type": "private",
                    "display_recipient": [{"id": 1}, {"id": 2}],
                    "subject": "",
                    "content": "<p>hi</p>",
                    "timestamp": 100
                },
                "flags": []
            }),
        );
        assert!(
            !fx.iter().any(|e| matches!(e, Effect::Notify { .. })),
            "muted DM must not notify: {fx:?}"
        );

        let mut loaded = DmInboxFlags::default();
        loaded.set_pinned(dm.clone(), true);
        reduce(
            &mut state,
            ModelInput::DmInboxFlagsLoaded {
                account: id,
                flags: loaded.clone(),
            },
        );
        assert_eq!(acct(&state).dm_inbox_flags, loaded);
    }

    #[test]
    fn mark_conversation_unread_requests_remove_read_flag_from_latest_message() {
        let (mut state, _id) = app();
        let dm = ConversationKey::direct_message([UserId(1), UserId(2)]);
        acct_mut(&mut state)
            .dm_conversations
            .push(crate::DmSummary {
                key: dm.clone(),
                max_message_id: MessageId(77),
                preview: None,
            });
        acct_mut(&mut state).active_conversation = Some(dm.clone());

        let fx = ui(&mut state, UiAction::MarkConversationUnread(dm));
        assert!(acct(&state).keeps_unread_until_view_changes);
        assert!(fx.iter().any(|e| matches!(
            e,
            Effect::Request {
                request: AccountRequest::MarkFlagsForNarrow {
                    message_ids,
                    request,
                },
                ..
            } if message_ids == &[MessageId(77)]
                && request.op == FlagOp::Remove
                && request.flag == "read"
                && request.anchor == Anchor::Message(77)
        )));
    }

    #[test]
    fn schedule_draft_sends_request_and_clears_draft_on_ok() {
        let (mut state, id) = app();
        let dm = ConversationKey::direct_message([UserId(1), UserId(2)]);
        let key = DraftKey::Conversation(dm);
        acct_mut(&mut state)
            .drafts
            .insert(key.clone(), DraftText("later message".to_owned()));

        let fx = ui(
            &mut state,
            UiAction::ScheduleDraft {
                key: key.clone(),
                deliver_at: 1_900_000_000,
            },
        );
        assert!(fx.iter().any(|e| matches!(
            e,
            Effect::Request {
                request: AccountRequest::CreateScheduledMessage {
                    draft_key,
                    request,
                    deliver_at: 1_900_000_000,
                },
                ..
            } if draft_key == &key && request.content == "later message"
        )));

        let fx = reduce(
            &mut state,
            ModelInput::Response {
                account: id.clone(),
                response: AccountResponse::ScheduledMessageCreated {
                    draft_key: key.clone(),
                    deliver_at: 1_900_000_000,
                    result: Ok(()),
                },
            },
        );
        assert_eq!(acct(&state).scheduled_set_for, Some(1_900_000_000));
        assert!(!acct(&state).drafts.contains_key(&key));
        assert!(fx.iter().any(|e| matches!(
            e,
            Effect::ClearDraft {
                key: cleared_key,
                ..
            } if cleared_key == &key
        )));

        ui(&mut state, UiAction::DismissScheduledNotice);
        assert_eq!(acct(&state).scheduled_set_for, None);

        // Duplicate submit is blocked while pending, newer typed text survives Ok, and Err keeps draft.
        acct_mut(&mut state)
            .drafts
            .insert(key.clone(), DraftText("first".to_owned()));
        let first_fx = ui(
            &mut state,
            UiAction::ScheduleDraft {
                key: key.clone(),
                deliver_at: 1_900_000_100,
            },
        );
        assert_eq!(first_fx.len(), 1);
        assert!(
            ui(
                &mut state,
                UiAction::ScheduleDraft {
                    key: key.clone(),
                    deliver_at: 1_900_000_200,
                },
            )
            .is_empty()
        );
        assert!(ui(&mut state, UiAction::SendDraft(key.clone())).is_empty());

        acct_mut(&mut state)
            .drafts
            .insert(key.clone(), DraftText("newer text".to_owned()));
        let fx = reduce(
            &mut state,
            ModelInput::Response {
                account: id.clone(),
                response: AccountResponse::ScheduledMessageCreated {
                    draft_key: key.clone(),
                    deliver_at: 1_900_000_100,
                    result: Ok(()),
                },
            },
        );
        assert!(fx.is_empty(), "must not clear edited draft: {fx:?}");
        assert_eq!(
            acct(&state).drafts.get(&key).map(|d| d.0.as_str()),
            Some("newer text")
        );

        ui(
            &mut state,
            UiAction::ScheduleDraft {
                key: key.clone(),
                deliver_at: 1_900_000_300,
            },
        );
        reduce(
            &mut state,
            ModelInput::Response {
                account: id,
                response: AccountResponse::ScheduledMessageCreated {
                    draft_key: key.clone(),
                    deliver_at: 1_900_000_300,
                    result: Err("boom".to_owned()),
                },
            },
        );
        assert_eq!(
            acct(&state).write_error.as_ref().and_then(WriteError::text),
            Some("boom")
        );
        assert!(acct(&state).pending_schedules.is_empty());
        assert_eq!(
            acct(&state).drafts.get(&key).map(|d| d.0.as_str()),
            Some("newer text")
        );
    }

    #[test]
    fn drop_deleted_previews_updates_max_message_id() {
        let (mut state, _id) = app();
        let dm = ConversationKey::direct_message([UserId(1), UserId(2)]);
        acct_mut(&mut state)
            .dm_conversations
            .push(crate::DmSummary {
                key: dm,
                max_message_id: MessageId(99),
                preview: Some(DmPreview {
                    message_id: MessageId(99),
                    sender_id: UserId(1),
                    sender_name: "Me".to_owned(),
                    preview_text: "hi".to_owned(),
                    timestamp: 100,
                }),
            });
        drop_deleted_previews(acct_mut(&mut state), &[MessageId(99)]);
        assert_eq!(
            acct(&state).dm_conversations[0].max_message_id,
            MessageId(0)
        );
        assert!(acct(&state).dm_conversations[0].preview.is_none());
    }
}
