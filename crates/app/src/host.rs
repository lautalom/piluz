//! [`AppHost`]: the Rune app state that owns the model, the view projection, the per-Account
//! stores, and the sync supervisors.

mod avatar;
mod background;
mod downloads;
mod place;
mod settings;
mod ship;
mod windows;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
#[cfg(not(target_os = "windows"))]
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rune::{LocalTime, Waker};
use tokio::sync::mpsc;
use url::Url;
use zapi::{Anchor, FlagOp, MessageDto, SubmessageDto, ZulipEvent, ZulipEventEnvelope};
use zmodel::{
    ALL_ORGS_SEARCH_LIMIT, AccountId, AccountRequest, AccountResponse, AccountSignedIn,
    AccountState, ActiveView, AllOrgSearch, AppState, AvatarError, CachedMessagesLoaded, ChannelId,
    ConnectionChanged, ConnectionState, ConversationKey, CrossOrgHit, DraftKey, DraftLoaded,
    Effect, HISTORY_PAGE, MessageId, MessageView, ModelInput, OutboxState, QueueReset,
    SidebarChange, UiAction, UserId, UserPresence, WriteError, next_outbox_retry,
    parse_search_query, reduce, reply_request,
};
use zplatform::{
    DeepLinkTarget, MemoryNotifier, MemorySecretStore, MemoryTrayController, NotificationReply,
    NotificationRequest, Notifier, PlatformError, SecretStore, StoredCredentials, TrayController,
    UpdateInfo,
};
use zstore::{
    AccountIndexEntry, AccountStore, AppSettings, CachedDmConversation, IncomingDraft, OutboxStore,
    SidebarSnapshot, StoreError, StoredMessage, StoredSubmessage,
};
use zsync::{SignalSender, SyncCommand, SyncSignal};
use zui::{
    HasViewState, HostIntent, LoginFormState, LoginSubmission, MediaPlaceholder, PendingUpload,
    PiluzViewState, SignInPrompt, SignInReason, UpdateProgress,
};

use self::place::Restore;
pub use self::ship::UrlOpener;
pub use self::windows::{APP_TITLE, MAIN_WINDOW, WindowRequest, window_key};
use self::windows::{SecondaryWindow, WindowState};
use crate::accounts::{
    ACTIVE_CONVERSATION_KEY, AUTO_MARK_READ_KEY, AccountClient, AccountVault, CompletedLogin,
    DM_INBOX_FLAGS_KEY, LoginSuccess, OpenedCachedAccount, ReadyCachedAccount, SavedAccountInput,
    VaultEvent, prune_cache,
};
use crate::media::{MediaPipeline, RuneImageDecoder};
use crate::sso_controller::{SchemeUpdate, SsoChecked, SsoController};
use crate::update_controller::{OfferedUpdate, UpdateController};
use crate::zulip_link::{self, ZulipLink};
use crate::{resolve_data_dir, resolve_external_url, validate_realm_url};

/// A message to scroll to in an Account's list.
struct Seek {
    account: AccountId,
    message_id: MessageId,
}

/// How long messages must stay seen, with no newer ones scrolling in, before they are marked
/// read.
const DEFAULT_SEEN_DEBOUNCE: Duration = Duration::from_millis(500);
/// Shown in a notification title for Zulip's empty "general chat" Topic.
pub(crate) const EMPTY_TOPIC_LABEL: &str = "general chat";
const INCOMING_DRAFTS_CHECK_INTERVAL: Duration = Duration::from_secs(2);
const MCP_CLIENTS_CHECK_INTERVAL: Duration = Duration::from_secs(1);
/// How often the host checks who has gone idle or offline by saying nothing.
const DEFAULT_PRESENCE_CHECK_INTERVAL: Duration = Duration::from_secs(60);
/// Longest typing wakeup timer. A later expiry is re-armed by the poll after the wakeup.
const MAX_MODEL_WAKEUP_MS: u64 = 3_600_000;
/// Shown when a file is attached while the Account has no live connection.
const OFFLINE_UPLOAD: &str = "Offline. Connect to upload files.";
/// Shown when a write could not be handed to the Account's supervisor.
const OFFLINE_WRITE: &str = "Offline. Connect and try again.";
/// The reason recorded for a fetch that could not be handed to the Account's supervisor.
const OFFLINE_FETCH: &str = "Offline.";
/// Shown when removing an Organization could not be saved, so it may come back.
const LIST_NOT_SAVED: &str = "Could not save the list of Organizations.";
/// Shown in an Organization whose database or image cache does not open.
const CACHE_UNREADABLE: &str =
    "Could not open this Organization's local cache. Remove it and sign in again.";
/// Name sent for an attachment whose file name is not valid UTF-8.
const FALLBACK_UPLOAD_NAME: &str = "upload.bin";

/// Results that background tasks hand back to the UI thread.
enum HostEvent {
    Sync(AccountId, Box<SyncSignal>),
    Vault(VaultEvent),
    /// An attachment read off the UI thread. The error text names no path or file.
    FileRead {
        account: AccountId,
        key: DraftKey,
        filename: String,
        result: Result<Vec<u8>, String>,
    },
    /// A file picked as a profile picture, read off the UI thread.
    PictureRead {
        account: AccountId,
        result: Result<avatar::Picture, AvatarError>,
    },
    /// A file picked as a custom window background, or `<data_dir>/background.img` at startup,
    /// read off the UI thread.
    BackgroundRead {
        generation: u64,
        from_picker: bool,
        result: Result<Vec<u8>, zmodel::BackgroundError>,
    },
    /// Completion of a serialized disk write or removal of `<data_dir>/background.img`.
    BackgroundDiskDone(background::BackgroundDiskResult),
    /// A clicked notification's `piluz://` link, from the notification click handler.
    NotificationClicked(String),
    /// Text typed into a notification, from the notification reply handler.
    NotificationReplied(NotificationReply),
    DraftsWaiting,
    /// Active `piluz --mcp` sessions changed on disk.
    McpClientsChanged(Vec<zui::McpClientStatus>),
    /// The sign-in methods of a checked server.
    SsoChecked(SsoChecked),
    /// The `zulip://` handler after a change or the startup look.
    SchemeUpdated(SchemeUpdate),
    /// The newer release, if any. The error text holds no URL query or credentials.
    UpdateChecked(Result<Option<OfferedUpdate>, String>),
    /// How far the download that began as number `attempt` has come.
    UpdateProgress {
        attempt: u64,
        progress: UpdateProgress,
    },
    /// The release that download `attempt` got ready to install.
    UpdateStaged {
        attempt: u64,
        result: Result<UpdateInfo, PlatformError>,
    },
    /// Whether the update helper took over, so Piluz has to quit.
    UpdateApplied(Result<(), PlatformError>),
    /// A background disk-cache write finished for `account`.
    MediaCached {
        account: AccountId,
    },
}

struct WakeupTimer<T> {
    scheduled: Option<(T, tokio::task::AbortHandle)>,
}

impl<T: PartialEq> WakeupTimer<T> {
    fn new() -> Self {
        Self { scheduled: None }
    }

    fn cancel(&mut self) {
        if let Some((_, handle)) = self.scheduled.take() {
            handle.abort();
        }
    }

    fn is_armed(&self, deadline: &T) -> bool {
        self.scheduled
            .as_ref()
            .is_some_and(|(scheduled, handle)| scheduled == deadline && !handle.is_finished())
    }

    fn has_pending(&self) -> bool {
        self.scheduled.is_some()
    }

    fn arm_after(
        &mut self,
        key: T,
        delay: Duration,
        runtime: Option<&tokio::runtime::Runtime>,
        waker: &Option<Waker>,
    ) {
        self.cancel();
        let (Some(runtime), Some(waker)) = (runtime, waker) else {
            return;
        };
        let waker = Some(waker.clone());
        let task = runtime.spawn(async move {
            tokio::time::sleep(delay).await;
            wake(&waker);
        });
        self.scheduled = Some((key, task.abort_handle()));
    }

    fn arm_until(
        &mut self,
        key: T,
        at: tokio::time::Instant,
        runtime: Option<&tokio::runtime::Runtime>,
        waker: &Option<Waker>,
    ) {
        self.cancel();
        let (Some(runtime), Some(waker)) = (runtime, waker) else {
            return;
        };
        let waker = Some(waker.clone());
        let task = runtime.spawn(async move {
            tokio::time::sleep_until(at).await;
            wake(&waker);
        });
        self.scheduled = Some((key, task.abort_handle()));
    }
}

impl WakeupTimer<Instant> {
    fn take_if_due(&mut self, now: Instant) -> bool {
        self.scheduled.take_if(|(at, _)| now >= *at).is_some()
    }
}

/// The state Rune runs: model, view projection, stores, and background work.
///
/// Network and keychain work happen on a Tokio runtime started by [`AppHost::start_runtime`];
/// their results come back through a channel drained by [`AppHost::poll_once`] on the UI
/// thread, which is also the only place the model and SQLite are touched.
///
/// `view`, the active Account, and the other state in [`WindowState`] are those of the window whose
/// turn it is, and the main window's between turns. See [`windows`].
pub struct AppHost {
    pub app_state: AppState,
    pub view: PiluzViewState,
    /// The key of the Organization's window whose turn it is, `None` for the main window.
    window: Option<String>,
    /// The Organizations' own windows by key.
    secondary_windows: BTreeMap<String, SecondaryWindow>,
    /// The state during a turn of a window that is not in `secondary_windows` any more.
    closing_window: Option<Box<WindowState>>,
    window_requests: Vec<WindowRequest>,
    /// A scripted or preview scene: no supervisors, no keychain reads, no network.
    pub offline_scene: bool,
    /// Whether clicked links go to the OS opener. Off in tests.
    pub allow_external_open: bool,
    settings: AppSettings,
    /// The languages the OS lists, most wanted first, for when the user picked none.
    system_languages: Vec<String>,
    /// Credentials, `accounts.json`, per-Account stores, removals, and sync supervisors.
    vault: AccountVault,
    runtime: Option<tokio::runtime::Runtime>,
    waker: Option<Waker>,
    poll_waker: Option<Waker>,
    events_tx: mpsc::UnboundedSender<HostEvent>,
    events_rx: mpsc::UnboundedReceiver<HostEvent>,
    signals_tx: Option<SignalSender>,
    /// Image caches, decode queues, small-image retention, and Organization logos.
    media: MediaPipeline,
    /// Monotonic counter incremented on every background pick or clear to discard stale reads,
    /// decodes, and writes.
    background_generation: u64,
    /// Set once a user clears the background or commits a newly picked one, cancelling any late
    /// startup load of the previous `<data_dir>/background.img`.
    background_startup_cancelled: bool,
    /// Serialized queue of `<data_dir>/background.img` writes and removals.
    background_disk_queue: std::collections::VecDeque<background::BackgroundDiskOp>,
    /// Whether a serialized `<data_dir>/background.img` disk operation is currently in flight.
    background_disk_busy: bool,
    /// Accounts whose sidebar changed in ways only a full snapshot can save, mapped to when the
    /// change was first queued so `snapshot_of` runs at most once per `SNAPSHOT_DEBOUNCE`.
    dirty_snapshots: BTreeMap<AccountId, Instant>,
    /// Accounts that just connected, so their unread messages on screen are queued again:
    /// messages seen offline were not marked read.
    recheck_seen: BTreeSet<AccountId>,
    /// Origin of the model clock passed in [`ModelInput::Tick`].
    started_at: Instant,
    /// The typing deadline (model time) the pending wakeup timer is set for, and the handle
    /// that cancels it.
    model_wakeup: WakeupTimer<u64>,
    /// When to check next whether somebody on screen went idle or offline and how old the messages
    /// in the Inbox's list are, and the handle that cancels the timer for it. `None` while no
    /// connected Organization has presence and the Inbox is closed.
    presence_wakeup: WakeupTimer<Instant>,
    presence_check_interval: Duration,
    notifier: Arc<dyn Notifier>,
    tray: Box<dyn TrayController>,
    /// Math renders for all windows.
    math: zui::MathClient,
    /// Whether a view held any math at the last poll.
    had_math: bool,
    /// Whether the window is focused, as reported by the window system.
    window_focused: bool,
    /// How long seen messages wait before they are marked read.
    seen_debounce: Duration,
    /// Messages seen on screen and not yet marked read, with the Account they belong to and
    /// when the debounce ends.
    pending_seen: Option<(AccountId, Vec<MessageId>, Instant)>,
    /// The debounce deadline the pending wakeup timer is set for, and the handle that
    /// cancels it.
    seen_wakeup: WakeupTimer<Instant>,
    /// Replaces the OS opener for browser URLs.
    url_opener: Option<UrlOpener>,
    /// In-flight `(account, url)` uploads requested for saving to the download directory.
    pending_downloads: BTreeSet<(AccountId, String)>,
    /// Browser SSO sign-in and `zulip://` URL-scheme state machine.
    sso: SsoController,
    /// Scheduled/manual update checks, staging downloads, and idle restarts.
    updates: UpdateController,
    /// Next scheduled update check timer.
    update_wakeup: WakeupTimer<Instant>,
    /// The place of the last run that is still being opened again.
    restore: Option<Restore>,
    /// The message a link clicked in this window named, until its list shows it.
    seek: Option<Seek>,
    /// [`Self::poll_once`] is applying events and actions. All-Organizations searches wait until
    /// it is done with them.
    in_poll: bool,
    /// The searches that wait, with the results to read again: the newest one per viewer.
    pending_all_org_searches: Vec<(AllOrgSearch, Vec<(AccountId, MessageId)>)>,
    /// [`Self::shutdown`] has run.
    shut_down: bool,
    /// The local calendar day (year, month, day) of the last poll. Message times leave out
    /// the date for today's messages, so the message list redraws when this changes.
    last_local_day: Option<(i32, u32, u32)>,
    /// How often the caches of all Accounts were searched, for unit tests.
    #[cfg(test)]
    all_org_searches: usize,
}

/// Counts only: no URLs, names, or message content.
impl fmt::Debug for AppHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppHost")
            .field("accounts", &self.app_state.accounts.len())
            .field("offline_scene", &self.offline_scene)
            .field("runtime", &self.runtime.is_some())
            .field("pending_images", &self.media.pending_count())
            .field("window_focused", &self.window_focused)
            .field("secondary_windows", &self.secondary_windows.len())
            .field(
                "pending_seen",
                &self.pending_seen.as_ref().map_or(0, |p| p.1.len()),
            )
            .field("pending_sso", &self.sso.is_pending())
            .field("has_updater", &self.updates.has_updater())
            .finish_non_exhaustive()
    }
}

impl HasViewState for AppHost {
    fn view_state(&self) -> &PiluzViewState {
        &self.view
    }

    fn view_state_mut(&mut self) -> &mut PiluzViewState {
        &mut self.view
    }

    /// Visible rows queued unread messages during a frame, which runs after this round's
    /// poll: take them now and arm the debounce timer, so an idle window still wakes to mark
    /// them read.
    fn on_seen_messages_queued(&mut self) {
        self.ingest_seen();
        self.schedule_seen_wakeup();
    }

    /// An image dropped for the memory cap scrolled back on screen. This too runs after the
    /// round's poll, so wake up for another.
    fn on_media_needed(&mut self) {
        self.media.mark_dirty();
        wake(&self.waker);
    }

    /// The next poll asks for the first messages. This runs after the round's poll as well.
    fn on_topics_shown(&mut self) {
        wake(&self.waker);
    }
}

fn wake(waker: &Option<Waker>) {
    if let Some(w) = waker {
        w();
    }
}

pub(super) fn send_event<E>(tx: &mpsc::UnboundedSender<E>, waker: &Option<Waker>, event: E) {
    if tx.send(event).is_ok() {
        wake(waker);
    }
}

/// The current time in milliseconds since the Unix epoch.
pub(crate) fn current_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

fn elapsed_ms(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// A cached row as the model's view type, with its poll or todo state replayed from the
/// stored submessages. Flags are sorted and deduplicated because rows cached before M2 may
/// hold them in server order.
fn stored_to_view(m: &StoredMessage, realm_url: &str) -> MessageView {
    let mut flags = m.flags.clone();
    flags.sort();
    flags.dedup();
    let submessages: Vec<SubmessageDto> = m
        .submessages
        .iter()
        .map(|s| SubmessageDto {
            id: s.id,
            message_id: s.message_id,
            sender_id: s.sender_id,
            msg_type: s.msg_type.clone(),
            content: s.content.clone(),
        })
        .collect();
    MessageView {
        id: m.id,
        sender_id: m.sender_id,
        sender_name: m.sender_name.clone(),
        timestamp: m.timestamp,
        conversation: m.conversation.clone(),
        body: Arc::new(zrender::parse_zulip_html(&m.content_html, realm_url)),
        flags,
        widget: zmodel::replay_submessages(&submessages),
        last_edit_timestamp: m.last_edit_timestamp,
        reactions: m.reactions.clone(),
        submessages,
    }
}

fn stored_submessage(s: SubmessageDto) -> StoredSubmessage {
    StoredSubmessage {
        id: s.id,
        message_id: s.message_id,
        sender_id: s.sender_id,
        msg_type: s.msg_type,
        content: s.content,
    }
}

/// Server messages as cache rows, reusing pre-parsed `views` matched by ID when present.
/// Messages the model cannot place in a Conversation are skipped.
fn stored_rows(
    messages: &[MessageDto],
    views: &[MessageView],
    realm_url: &str,
) -> Vec<StoredMessage> {
    let mut view_at = 0;
    messages
        .iter()
        .filter_map(|dto| {
            let id = MessageId(dto.id);
            if let Some(offset) = views[view_at..].iter().position(|v| v.id == id) {
                view_at += offset;
                let view = &views[view_at];
                view_at += 1;
                return Some(StoredMessage::from_view(view, dto.content.clone()));
            }
            MessageView::from_dto(dto, realm_url)
                .map(|view| StoredMessage::from_view(&view, dto.content.clone()))
        })
        .collect()
}

/// Whether `rows`, a page of at most `limit` cached messages that ends where it should, starts at
/// the first message of `conv`. The cache may know that it has that message while the page stops
/// short of it.
fn starts_at_the_first_message(
    store: &AccountStore,
    conv: &ConversationKey,
    rows: &[StoredMessage],
    limit: usize,
) -> Result<bool, StoreError> {
    let Some(first) = rows.iter().map(|m| m.id).min() else {
        return Ok(false);
    };
    if !store.conversation_found_oldest(conv)? {
        return Ok(false);
    }
    Ok(rows.len() < limit || store.load_messages_before(conv, first, 1)?.is_empty())
}

/// Total typing entries across Accounts. A tick only removes entries, so a change in this
/// count is exactly a change in what the typing indicators show.
fn typing_entries(app: &AppState) -> usize {
    app.accounts
        .iter()
        .flat_map(|a| a.typing.values())
        .map(Vec::len)
        .sum()
}

/// The earliest typing deadline across Accounts: an incoming typing indicator expiring, or
/// the moment this client's own typing notice goes idle and a `stop` is due.
fn earliest_typing_expiry(app: &AppState) -> Option<u64> {
    let incoming = app
        .accounts
        .iter()
        .flat_map(|a| a.typing.values().flatten())
        .map(|e| e.expires_at_ms);
    let outgoing = app.accounts.iter().filter_map(|a| {
        a.outgoing_typing
            .as_ref()
            .map(|o| o.last_edited_ms.saturating_add(a.typing_stopped_wait_ms))
    });
    incoming.chain(outgoing).min()
}

/// The state of every message on its way. A tick can start the next attempt of one.
fn outbox_states(app: &AppState) -> Vec<OutboxState> {
    let entries = app.accounts.iter().flat_map(|a| &a.outbox);
    entries.map(|e| e.state.clone()).collect()
}

/// Whether `action` only edits composer or edit-box text, so the view needs the composer
/// re-projected but not the sidebar or the message rows.
fn is_text_edit(action: &UiAction) -> bool {
    matches!(
        action,
        UiAction::EditDraft { .. }
            | UiAction::SetNewTopicName { .. }
            | UiAction::UpdateEditContent(_)
    )
}

/// The file name part of an attachment path, without any directory component.
fn upload_filename(path: &Path) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(FALLBACK_UPLOAD_NAME)
        .to_owned()
}

/// Why [`read_capped`] refused a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadError {
    NotRegular,
    Unreadable,
    TooLarge,
    Empty,
}

/// Reads an attachment of at most `max_bytes`. Runs on a blocking thread. The error text never
/// holds the path or the file name.
fn read_upload(path: &Path, max_bytes: u64, limit_mib: u64) -> Result<Vec<u8>, String> {
    read_capped(path, max_bytes).map_err(|err| match err {
        ReadError::NotRegular => "Only regular files can be uploaded.".to_owned(),
        ReadError::Unreadable => "Could not read the selected file.".to_owned(),
        ReadError::TooLarge => format!("File exceeds the {limit_mib} MiB server limit."),
        ReadError::Empty => "Selected file is empty.".to_owned(),
    })
}

/// Reads a file of at most `max_bytes`. Directories, FIFOs, and devices are refused, and the read
/// stops one byte past the limit so a file that grows after the size check cannot be read whole.
fn read_capped(path: &Path, max_bytes: u64) -> Result<Vec<u8>, ReadError> {
    // Checked before opening too, because opening a FIFO blocks until a writer appears.
    let meta = std::fs::metadata(path).map_err(|_| ReadError::Unreadable)?;
    if !meta.is_file() {
        return Err(ReadError::NotRegular);
    }
    let file = std::fs::File::open(path).map_err(|_| ReadError::Unreadable)?;
    let meta = file.metadata().map_err(|_| ReadError::Unreadable)?;
    if !meta.is_file() {
        return Err(ReadError::NotRegular);
    }
    if meta.len() > max_bytes {
        return Err(ReadError::TooLarge);
    }
    let mut bytes = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| ReadError::Unreadable)?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > max_bytes {
        return Err(ReadError::TooLarge);
    }
    if bytes.is_empty() {
        return Err(ReadError::Empty);
    }
    Ok(bytes)
}

fn snapshot_of(acct: &AccountState) -> SidebarSnapshot {
    SidebarSnapshot {
        realm_name: acct.realm_name.clone(),
        user_id: acct.user_id,
        feature_level: acct.feature_level,
        users: acct.users.values().cloned().collect(),
        channels: acct.channels.values().cloned().collect(),
        topics: acct.topics.iter().map(|(c, t)| (*c, t.clone())).collect(),
        user_topics: acct.unread.topic_policies(),
        dm_conversations: acct
            .dm_conversations
            .iter()
            .filter_map(|d| match &d.key {
                ConversationKey::DirectMessage(users) => Some(CachedDmConversation {
                    user_ids: users.clone(),
                    max_message_id: d.max_message_id,
                }),
                ConversationKey::ChannelTopic { .. } => None,
            })
            .collect(),
        custom_emoji: acct.custom_emoji.clone(),
    }
}

/// Fills `acct` from a cached sidebar snapshot.
fn apply_snapshot(acct: &mut AccountState, snap: SidebarSnapshot) {
    acct.realm_name = snap.realm_name;
    if snap.user_id.is_some() {
        acct.user_id = snap.user_id;
    }
    acct.feature_level = snap.feature_level;
    acct.users = snap.users.into_iter().map(|u| (u.id, u)).collect();
    for ch in snap.channels.iter().filter(|c| c.subscribed) {
        acct.unread.set_channel_muted(ch.id, ch.muted);
    }
    acct.channels = snap.channels.into_iter().map(|c| (c.id, c)).collect();
    for (channel, topics) in snap.topics {
        acct.apply_topics(channel, topics);
    }
    for (channel, topic, policy) in &snap.user_topics {
        acct.unread.set_topic_policy(*channel, topic, *policy);
    }
    for dm in snap.dm_conversations {
        acct.note_dm(
            ConversationKey::direct_message(dm.user_ids),
            dm.max_message_id,
        );
    }
    acct.set_custom_emoji(snap.custom_emoji);
}

/// The cached Topic or Direct Message with the newest message.
fn newest_cached_conversation(acct: &AccountState) -> Option<ConversationKey> {
    let topic = acct
        .topics
        .iter()
        .flat_map(|(channel, topics)| {
            topics.iter().map(move |t| {
                (
                    t.max_message_id,
                    ConversationKey::channel_topic(*channel, t.name.clone()),
                )
            })
        })
        .max_by_key(|(id, _)| *id);
    let dm = acct
        .dm_conversations
        .first()
        .map(|d| (d.max_message_id, d.key.clone()));
    [topic, dm]
        .into_iter()
        .flatten()
        .max_by_key(|(id, _)| *id)
        .map(|(_, key)| key)
}

/// What the update helper sets for the version it starts. `RUNE_UPDATE_*` keys that a later Rune
/// adds are matched by prefix.
#[cfg(not(target_os = "windows"))]
const UPDATE_HANDOFF_ENV: [&str; 7] = [
    "RUNE_RELAUNCH_AFTER",
    "RUNE_READY_DIR",
    "RUNE_UPDATE_READY_FD",
    "RUNE_UPDATE_WAIT_FD",
    "RUNE_UPDATE_STDERR_PIPE",
    "RUNE_UPDATE_WARMED",
    "RUNE_UPDATE_PREV_PID",
];

/// Keeps the update helper's variables from `cmd`. They stay in Piluz's own environment after an
/// update (docs/rune-gaps.md, gap 21), and a browser would pass them on to the `piluz <link>` it
/// starts later. That process would wait for a helper and exit without delivering the link.
#[cfg(not(target_os = "windows"))]
fn scrub_update_handoff_env(cmd: &mut std::process::Command) {
    for key in UPDATE_HANDOFF_ENV {
        cmd.env_remove(key);
    }
    for (key, _) in std::env::vars_os() {
        if key.to_str().is_some_and(|k| k.starts_with("RUNE_UPDATE_")) {
            cmd.env_remove(key);
        }
    }
}

/// Hands `url` to the OS opener without waiting on it, and returns whether the opener started.
/// Anything but `http` and `https` is refused. The URL is passed as a single argument, never
/// through a shell, and the opener's output is dropped because it can repeat the URL.
fn open_external(url: &Url) -> bool {
    if !matches!(url.scheme(), "http" | "https") {
        tracing::info!("refused to open a link with an unsupported scheme");
        return false;
    }
    #[cfg(target_os = "windows")]
    {
        let opened = zplatform::open_external_url(url.as_str()).is_ok();
        if !opened {
            tracing::warn!("could not open an external link");
        }
        opened
    }
    #[cfg(not(target_os = "windows"))]
    {
        #[cfg(target_os = "macos")]
        let mut cmd = std::process::Command::new("open");
        #[cfg(not(target_os = "macos"))]
        let mut cmd = std::process::Command::new("xdg-open");
        scrub_update_handoff_env(&mut cmd);
        cmd.arg(url.as_str())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        match cmd.spawn() {
            Ok(mut child) => {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                true
            }
            Err(err) => {
                tracing::warn!(error = %err.kind(), "could not start the URL opener");
                false
            }
        }
    }
}

/// Sender names of the messages persisted in one effect batch, for notifications about
/// messages outside the open Conversation. Empty unless the batch notifies.
fn notification_senders(fx: &[Effect]) -> BTreeMap<(AccountId, MessageId), String> {
    if !fx.iter().any(|e| matches!(e, Effect::Notify { .. })) {
        return BTreeMap::new();
    }
    fx.iter()
        .filter_map(|e| match e {
            Effect::PersistMessages {
                account, messages, ..
            } => Some((account, messages)),
            _ => None,
        })
        .flat_map(|(account, messages)| {
            messages.iter().map(move |m| {
                (
                    (account.clone(), MessageId(m.id)),
                    m.sender_full_name.clone(),
                )
            })
        })
        .collect()
}

/// The Account and the Conversation a `piluz://` link names. Neither has to exist.
pub(crate) fn conversation_of_link(target: DeepLinkTarget) -> (AccountId, ConversationKey) {
    match target {
        DeepLinkTarget::ChannelTopic {
            account_id,
            channel_id,
            topic,
        } => (
            AccountId(account_id),
            ConversationKey::channel_topic(ChannelId(channel_id), topic),
        ),
        DeepLinkTarget::DirectMessage {
            account_id,
            user_ids,
        } => (
            AccountId(account_id),
            ConversationKey::direct_message(user_ids.into_iter().map(UserId)),
        ),
    }
}

pub(crate) fn conversation_link(account: &AccountId, conversation: &ConversationKey) -> String {
    let account_id = account.0.clone();
    zplatform::format_deep_link(&match conversation {
        ConversationKey::ChannelTopic { channel_id, topic } => DeepLinkTarget::ChannelTopic {
            account_id,
            channel_id: channel_id.0,
            topic: topic.clone(),
        },
        ConversationKey::DirectMessage(users) => DeepLinkTarget::DirectMessage {
            account_id,
            user_ids: users.iter().map(|u| u.0).collect(),
        },
    })
}

async fn announce_incoming_drafts(
    data_dir: PathBuf,
    events: mpsc::UnboundedSender<HostEvent>,
    waker: Option<Waker>,
) {
    let mut announced = Vec::new();
    let mut checks = tokio::time::interval(INCOMING_DRAFTS_CHECK_INTERVAL);
    loop {
        checks.tick().await;
        let waiting = zstore::incoming_draft_files(&data_dir).unwrap_or_else(|err| {
            tracing::debug!(error = %err, "could not look for incoming drafts");
            Vec::new()
        });
        if !waiting.is_empty() && waiting != announced {
            send_event(&events, &waker, HostEvent::DraftsWaiting);
        }
        announced = waiting;
    }
}

async fn announce_mcp_clients(
    data_dir: PathBuf,
    initial: Vec<zui::McpClientStatus>,
    events: mpsc::UnboundedSender<HostEvent>,
    waker: Option<Waker>,
) {
    let mut last = initial;
    let mut checks = tokio::time::interval(MCP_CLIENTS_CHECK_INTERVAL);
    loop {
        checks.tick().await;
        let scan_dir = data_dir.clone();
        let clients = match tokio::task::spawn_blocking(move || {
            zstore::list_active_mcp_clients(&scan_dir).map(project_mcp_clients)
        })
        .await
        {
            Ok(Ok(clients)) => clients,
            Ok(Err(err)) => {
                tracing::debug!(error = %err, "could not list active MCP clients");
                continue;
            }
            Err(err) => {
                tracing::debug!(error = %err, "MCP presence scan task failed");
                continue;
            }
        };
        if last != clients {
            last = clients.clone();
            send_event(&events, &waker, HostEvent::McpClientsChanged(clients));
        }
    }
}

fn current_piluz_binary_path() -> String {
    let exe = std::env::current_exe().ok();
    #[cfg(target_os = "linux")]
    {
        let appdir = std::env::var_os("APPDIR");
        let appimage = std::env::var_os("APPIMAGE");
        resolve_piluz_binary_path(exe.as_deref(), appdir.as_deref(), appimage.as_deref())
    }
    #[cfg(not(target_os = "linux"))]
    resolve_piluz_binary_path(exe.as_deref(), cfg!(target_os = "macos"))
}

#[cfg(target_os = "linux")]
fn resolve_piluz_binary_path(
    exe: Option<&Path>,
    appdir: Option<&std::ffi::OsStr>,
    appimage: Option<&std::ffi::OsStr>,
) -> String {
    // Only use `$APPIMAGE` when this binary actually runs inside the matching mounted `$APPDIR`
    // (programs launched from an AppImage inherit `$APPDIR`/`$APPIMAGE` into child processes).
    if let (Some(appdir), Some(appimage)) = (appdir, appimage) {
        let mounted = Path::new(appdir);
        let image = Path::new(appimage);
        if mounted.is_absolute()
            && mounted.parent().is_some()
            && exe.is_some_and(|p| p.starts_with(mounted))
            && image.is_absolute()
            && let Some(s) = image.to_str().filter(|s| !s.is_empty())
        {
            return s.to_owned();
        }
    }
    exe_path_string(exe, false)
}

#[cfg(not(target_os = "linux"))]
fn resolve_piluz_binary_path(exe: Option<&Path>, macos: bool) -> String {
    exe_path_string(exe, macos)
}

fn exe_path_string(exe: Option<&Path>, macos: bool) -> String {
    let Some(s) = exe.and_then(|p| p.to_str()).filter(|s| !s.is_empty()) else {
        return "piluz".to_owned();
    };
    // Avoid persisting a single-launch Gatekeeper App Translocation path on macOS.
    if macos && s.contains("/AppTranslocation/") {
        return "/Applications/Piluz.app/Contents/MacOS/piluz".to_owned();
    }
    s.to_owned()
}

fn project_mcp_clients(records: Vec<zstore::McpClientRecord>) -> Vec<zui::McpClientStatus> {
    records
        .into_iter()
        .map(|r| {
            let name = r.display_name().map(ToOwned::to_owned);
            zui::McpClientStatus {
                session_id: r.session_id,
                name,
                version: r.client_version,
                protocol_version: r.protocol_version,
                connected_at_unix_ms: r.connected_at_unix_ms,
                last_tool: r.last_tool,
            }
        })
        .collect()
}

impl AppHost {
    fn empty(data_dir: Option<PathBuf>, secret_store: Arc<dyn SecretStore>) -> Self {
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        let mut view = PiluzViewState::default();
        view.shared.mcp_binary_path = current_piluz_binary_path();
        Self {
            app_state: AppState::default(),
            view,
            window: None,
            secondary_windows: BTreeMap::new(),
            closing_window: None,
            window_requests: Vec::new(),
            offline_scene: false,
            allow_external_open: false,
            settings: AppSettings::default(),
            system_languages: Vec::new(),
            vault: AccountVault::new(data_dir, secret_store),
            runtime: None,
            waker: None,
            poll_waker: None,
            events_tx,
            events_rx,
            signals_tx: None,
            media: MediaPipeline::new(),
            background_generation: 0,
            background_startup_cancelled: false,
            background_disk_queue: std::collections::VecDeque::new(),
            background_disk_busy: false,
            dirty_snapshots: BTreeMap::new(),
            recheck_seen: BTreeSet::new(),
            started_at: Instant::now(),
            model_wakeup: WakeupTimer::new(),
            presence_wakeup: WakeupTimer::new(),
            presence_check_interval: DEFAULT_PRESENCE_CHECK_INTERVAL,
            notifier: Arc::new(MemoryNotifier::new()),
            tray: Box::new(MemoryTrayController::new()),
            math: zui::MathClient::default(),
            had_math: false,
            window_focused: false,
            seen_debounce: DEFAULT_SEEN_DEBOUNCE,
            pending_seen: None,
            seen_wakeup: WakeupTimer::new(),
            pending_downloads: BTreeSet::new(),
            url_opener: None,
            sso: SsoController::new(),
            updates: UpdateController::new(),
            update_wakeup: WakeupTimer::new(),
            restore: None,
            seek: None,
            in_poll: false,
            pending_all_org_searches: Vec::new(),
            shut_down: false,
            last_local_day: None,
            #[cfg(test)]
            all_org_searches: 0,
        }
    }

    /// Replaces the notification backend (an in-memory recorder by default).
    pub fn with_notifier(mut self, notifier: Arc<dyn Notifier>) -> Self {
        self.notifier = notifier;
        self
    }

    /// Replaces the tray badge backend (an in-memory recorder by default).
    pub fn with_tray(mut self, tray: Box<dyn TrayController>) -> Self {
        self.tray = tray;
        self
    }

    /// Records whether the window is focused. Losing focus drops its messages waiting to be
    /// marked read; gaining it queues the unread messages on screen again, since nothing
    /// scrolled while the window was in the background, and arms the debounce timer for them.
    pub fn set_window_focused(&mut self, focused: bool) {
        let was_focused = self.window_focused;
        self.window_focused = focused;
        if !focused {
            self.clear_pending_seen();
        } else if !was_focused {
            self.view.recheck_visible_rows();
            self.ingest_seen();
            self.schedule_seen_wakeup();
        }
    }

    /// How long seen messages wait before they are marked read (500 ms by default).
    pub fn set_seen_debounce(&mut self, debounce: Duration) {
        self.seen_debounce = debounce;
    }

    pub fn set_poll_waker(&mut self, waker: Waker) {
        self.poll_waker = Some(waker);
    }

    pub fn take_poll_waker(&mut self) -> Option<Waker> {
        self.poll_waker.take()
    }

    /// Wakes the UI thread when a math render finishes.
    pub fn set_math_waker(&mut self, waker: Waker) {
        self.math.set_waker(waker);
    }

    /// Installs the local image decoder so offline `--scene` windows can also decode user-picked
    /// background images without starting the network runtime.
    pub fn set_image_decoder_waker(&mut self, waker: Waker) {
        self.media
            .set_decoder(Some(Box::new(RuneImageDecoder::new(waker))));
    }

    /// Whether math finished rendering since the last call, so the view must redraw.
    pub fn poll_math(&mut self) -> bool {
        self.math.changed()
    }

    /// Builds the host from the local cache alone: no network and no keychain access.
    ///
    /// Loads `accounts.json`, opens each Account's database and media cache, restores the
    /// sidebar snapshot and the open Conversation's newest cached messages, and projects the
    /// view. The login form opens when there is no Account.
    pub fn new_offline(data_dir: PathBuf, secret_store: Arc<dyn SecretStore>) -> Self {
        let started = Instant::now();
        let mut host = Self::empty(Some(data_dir.clone()), secret_store);
        let entries = host.vault.load_index();
        let mut messages = 0usize;
        for entry in &entries {
            messages += host.load_cached_account(entry);
        }
        host.app_state.active_account = host.app_state.accounts.first().map(|a| a.id.clone());
        host.settings = settings::load(&data_dir);
        host.apply_settings();
        host.begin_restore();
        host.view.sync_from_app_state(&host.app_state);
        host.load_wanted_dm_previews();
        host.continue_restore();
        host.view.open_login_if_empty();
        // The first frame already says which images are external.
        host.request_media();
        tracing::info!(
            cold_load_ms = elapsed_ms(started),
            accounts = host.app_state.accounts.len(),
            messages,
            "loaded cached state"
        );
        host
    }

    /// [`Self::new_offline`] on `PILUZ_DATA_DIR` (or the platform data directory) with the OS
    /// keychain as the secret store, drawn in the OS language. Used by the binary's
    /// `AppSpec::init`.
    pub fn new_from_env() -> Self {
        let secret_store: Arc<dyn SecretStore> = Arc::from(zplatform::default_secret_store());
        let mut host = match resolve_data_dir() {
            Ok(dir) => Self::new_offline(dir, secret_store),
            Err(err) => {
                tracing::warn!(error = %err, "no data directory; nothing is saved");
                let mut host = Self::empty(None, secret_store);
                host.view = PiluzViewState::from_app_state(&host.app_state);
                host.view.shared.mcp_binary_path = current_piluz_binary_path();
                host.view.open_login_if_empty();
                host
            }
        };
        host.allow_external_open = true;
        host.set_languages(&rune_i18n::system_languages());
        // Scripted and offscreen runs stay away from the notification server and the
        // launcher badge.
        if !rune::is_headless() {
            host.notifier = Arc::from(zplatform::default_notifier());
            host.tray = zplatform::default_tray_controller();
        }
        host
    }

    /// Routes clicks on this app's notifications to the UI thread as deep links. Call it
    /// after [`Self::start_runtime`] so the click can wake the event loop.
    pub fn install_notification_click_handler(&self) {
        let events = self.events_tx.clone();
        let waker = self.waker.clone();
        zplatform::install_click_handler(move |link| {
            send_event(&events, &waker, HostEvent::NotificationClicked(link));
        });
    }

    /// Routes replies typed into this app's notifications to the UI thread. Call it after
    /// [`Self::start_runtime`], as [`Self::install_notification_click_handler`].
    pub fn install_notification_reply_handler(&self) {
        let events = self.events_tx.clone();
        let waker = self.waker.clone();
        zplatform::install_reply_handler(move |reply| {
            send_event(&events, &waker, HostEvent::NotificationReplied(reply));
        });
    }

    /// Sends a reply typed into a notification to the Conversation its link names, through that
    /// Account's supervisor. The open Conversation, the active Account, and every Draft stay as
    /// they are. Returns whether the message was handed over.
    ///
    /// Blank text, a malformed link, and an unknown Account are ignored. A reply that cannot be
    /// sent, now or when the server answers, is announced by a notification, since the text is
    /// gone from the first one.
    pub fn handle_notification_reply(&mut self, reply: &NotificationReply) -> bool {
        if reply.text.trim().is_empty() {
            return false;
        }
        let Some(target) = zplatform::parse_deep_link(&reply.deep_link) else {
            tracing::info!("ignored a notification reply with a malformed link");
            return false;
        };
        let (id, conversation) = conversation_of_link(target);
        let Some(acct) = self.app_state.account(&id) else {
            tracing::info!("ignored a notification reply for an unknown account");
            return false;
        };
        let sent = reply_request(acct, &conversation, &reply.text).is_some_and(|request| {
            let command = SyncCommand::Request(AccountRequest::SendReply {
                conversation: conversation.clone(),
                request,
            });
            self.send_command(&id, command)
        });
        if !sent {
            tracing::info!(account = %id, "could not send a notification reply");
            self.announce_failed_reply(&id, &conversation);
        }
        sent
    }

    /// Opens the Conversation a `piluz://` link names: in the window of its Organization if that
    /// is open, else in the main one, which switches to its Account first. Returns false for a
    /// malformed link or an Account this host does not have.
    pub fn handle_deep_link(&mut self, url: &str) -> bool {
        let Some(target) = zplatform::parse_deep_link(url) else {
            tracing::info!("ignored a malformed deep link");
            return false;
        };
        let (account, conv) = conversation_of_link(target);
        if self.app_state.account(&account).is_none() {
            tracing::info!("ignored a deep link for an unknown account");
            return false;
        }
        // The OS opens links between polls. Typed text and queued actions name no Account, so they
        // have to reach the one they were made in before another becomes active.
        self.drain_all_windows();
        if self.app_state.account(&account).is_none() {
            // One of those actions removed it.
            self.sync_windows();
            return false;
        }
        let own = self.window_of(&account);
        self.request_focus(own.as_deref());
        self.in_window(own.as_deref(), |host| {
            if host.window.is_none() {
                // Also when the link names the Conversation that is being opened again.
                host.forget_restore();
            }
            host.view.login.open = false;
            host.view.close_dialogs();
            host.view.leave_sidebar();
            if host.app_state.active_account.as_ref() != Some(&account) {
                host.clear_pending_seen();
                host.reduce_and_run(ModelInput::Ui(UiAction::SelectAccount(account)));
            }
            host.open_conversation(conv);
        });
        self.sync_windows();
        true
    }

    /// Opens one cached Account and returns how many messages it loaded. An Account whose cache does
    /// not open is still listed, without resources, so that the user can remove it.
    fn load_cached_account(&mut self, entry: &AccountIndexEntry) -> usize {
        if self.vault.data_dir().is_none() {
            return 0;
        }
        let id = entry.account_id.clone();
        let mut acct = AccountState::new(id.clone(), entry.realm_url.clone());
        acct.user_id = Some(entry.user_id);
        acct.realm_icon_url = entry.realm_icon_url.clone();
        let OpenedCachedAccount::Ready(ready) = self.vault.open_cached_account(entry) else {
            acct.realm_name = entry.display_name.clone();
            acct.write_error = Some(WriteError::Other(CACHE_UNREADABLE.to_owned()));
            self.app_state.accounts.push(acct);
            return 0;
        };
        let ReadyCachedAccount {
            snapshot,
            saved_active,
            saved_input,
            media,
        } = *ready;
        if let Some(snap) = snapshot {
            apply_snapshot(&mut acct, snap);
        }
        acct.defer_dm_previews();
        let active = saved_active.or_else(|| newest_cached_conversation(&acct));
        self.app_state.accounts.push(acct);
        self.apply_saved_input(&id, saved_input);
        // After the Drafts are read, which would give up a queued prune.
        self.vault.prune_account_cache(&id, active.as_ref());
        self.media
            .attach_account(id.clone(), media, &entry.realm_url);
        let Some(conv) = active else {
            return 0;
        };
        if let Some(acct) = self.app_state.account_mut(&id) {
            acct.set_active_view(Some(ActiveView::for_conversation(conv.clone())));
            acct.messages.reset(Some(conv.clone()));
        }
        self.load_cached_messages(&id, &conv, None)
    }

    /// Applies the auto-mark-read setting, Drafts, and outbox read from local storage into the
    /// Account's model state, so they show at once before any network call.
    fn apply_saved_input(&mut self, id: &AccountId, saved: SavedAccountInput) {
        if let Some(enabled) = saved.auto_mark_read {
            reduce(
                &mut self.app_state,
                ModelInput::AutoMarkReadLoaded {
                    account: id.clone(),
                    enabled,
                },
            );
        }
        if let Some(flags) = saved.dm_inbox_flags {
            reduce(
                &mut self.app_state,
                ModelInput::DmInboxFlagsLoaded {
                    account: id.clone(),
                    flags,
                },
            );
        }
        for (key, text) in saved.drafts {
            reduce(
                &mut self.app_state,
                ModelInput::DraftLoaded(DraftLoaded {
                    account: id.clone(),
                    key,
                    text,
                }),
            );
        }
        if !saved.outbox.is_empty() {
            // Nothing is sent yet: the Account is not connected.
            reduce(
                &mut self.app_state,
                ModelInput::OutboxLoaded {
                    account: id.clone(),
                    entries: saved.outbox,
                },
            );
        }
    }

    /// Loads the cached messages before `before_id`, if the open Conversation still starts at
    /// that message. The cache may hold a sparse range, so this stands in for the server's page
    /// only while there is none.
    fn load_older_cached(&mut self, id: &AccountId, conv: &ConversationKey, before_id: MessageId) {
        let adjacent = self.app_state.account(id).is_some_and(|a| {
            a.messages.conversation.as_ref() == Some(conv)
                && a.messages
                    .id_range()
                    .is_some_and(|(min, _)| min == before_id)
        });
        if adjacent {
            self.load_cached_messages(id, conv, Some(before_id));
        }
    }

    /// Reads a page of cached messages (the newest, or those before `before`) into the model.
    fn load_cached_messages(
        &mut self,
        id: &AccountId,
        conv: &ConversationKey,
        before: Option<MessageId>,
    ) -> usize {
        let (Some(store), Some(acct)) = (self.vault.store(id), self.app_state.account(id)) else {
            return 0;
        };
        let limit = HISTORY_PAGE as usize;
        let rows = match before {
            None => store.load_recent_messages(conv, limit),
            Some(before_id) => store.load_messages_before(conv, before_id, limit),
        };
        let rows = match rows {
            Ok(rows) => rows,
            Err(err) => {
                tracing::warn!(account = %id, error = %err, "could not read cached messages");
                return 0;
            }
        };
        let messages: Vec<MessageView> = rows
            .iter()
            .map(|m| stored_to_view(m, &acct.realm_url))
            .collect();
        let count = messages.len();
        let found_oldest = match starts_at_the_first_message(store, conv, &rows, limit) {
            Ok(found) => found,
            Err(err) => {
                tracing::warn!(account = %id, error = %err, "could not read the history state");
                false
            }
        };
        if count > 0 {
            reduce(
                &mut self.app_state,
                ModelInput::CachedMessagesLoaded(CachedMessagesLoaded {
                    account: id.clone(),
                    conversation: conv.clone(),
                    messages,
                    found_oldest,
                }),
            );
        }
        count
    }

    /// An empty host for a `--scene` run. It has no data directory and stays an offline scene,
    /// so it never opens the user's Accounts, even in a release build, where Rune ignores
    /// `--scene` and no scene function runs.
    pub fn new_scene() -> Self {
        let mut host = Self::empty(None, Arc::new(MemorySecretStore::new()));
        host.reset_offline_scene();
        host
    }

    /// Empties the host for a deterministic preview scene that never reaches the network or
    /// the keychain.
    pub fn reset_offline_scene(&mut self) {
        self.shutdown();
        self.close_secondary_windows();
        self.vault.reset_offline();
        self.app_state = AppState::default();
        self.settings = AppSettings::default();
        self.view = PiluzViewState::from_app_state(&self.app_state);
        self.view.login.open = false;
        self.offline_scene = true;
        self.sso.clear_checked();
        self.media.reset_all();
    }

    /// Loads one offline demo scene into the host.
    #[cfg(any(debug_assertions, test, feature = "scenes"))]
    pub fn load_demo_scene(&mut self, app_state: Option<AppState>, view: PiluzViewState) {
        self.reset_offline_scene();
        if let Some(state) = app_state {
            self.app_state = state;
        }
        self.view = view;
    }

    /// The `login` scene: no Organization, login form open.
    #[cfg(any(debug_assertions, test, feature = "scenes"))]
    pub fn show_login(&mut self) {
        self.reset_offline_scene();
        self.view.login.open = true;
    }

    /// The `login-sso` scene: the login form after "Check server" found browser sign-in
    /// methods.
    #[cfg(any(debug_assertions, test, feature = "scenes"))]
    pub fn show_demo_login_sso(&mut self) {
        self.load_demo_scene(None, PiluzViewState::demo_login_sso());
    }

    /// The `m5-rtl` scene: a demo Organization with Arabic messages, which read right to left.
    #[cfg(any(debug_assertions, test, feature = "scenes"))]
    pub fn show_demo_rtl(&mut self) {
        self.load_demo_scene(Some(zui::demo_rtl_app_state()), PiluzViewState::demo_rtl());
    }

    /// Starts background work: the Tokio runtime, image decoding (when `waker` is given),
    /// credential loading off the UI thread, and one supervisor per Account with stored
    /// credentials. Also tries again to delete what is left of Accounts removed earlier. Does
    /// nothing in an offline scene or when already started.
    pub fn start_runtime(&mut self, waker: Option<Waker>) {
        if self.offline_scene || self.runtime.is_some() {
            return;
        }
        let runtime = match tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .max_blocking_threads(4)
            .thread_name("piluz-net")
            .enable_all()
            .build()
        {
            Ok(rt) => rt,
            Err(err) => {
                tracing::error!(error = %err.kind(), "could not start the network runtime");
                return;
            }
        };
        self.media.set_decoder(
            waker
                .clone()
                .map(|w| Box::new(RuneImageDecoder::new(w)) as Box<dyn crate::media::ImageDecoder>),
        );
        self.waker = waker;
        self.load_saved_background();

        let (signals_tx, mut signals_rx) = mpsc::unbounded_channel::<(AccountId, SyncSignal)>();
        let events = self.events_tx.clone();
        let forward_waker = self.waker.clone();
        runtime.spawn(async move {
            while let Some((account, signal)) = signals_rx.recv().await {
                if events
                    .send(HostEvent::Sync(account, Box::new(signal)))
                    .is_err()
                {
                    break;
                }
                wake(&forward_waker);
            }
        });
        self.signals_tx = Some(signals_tx);
        if let Some(data_dir) = self.vault.data_dir().map(Path::to_path_buf) {
            let initial_mcp = zstore::list_active_mcp_clients(&data_dir)
                .map(project_mcp_clients)
                .unwrap_or_default();
            self.view.shared.mcp_clients = initial_mcp.clone();
            runtime.spawn(announce_incoming_drafts(
                data_dir.clone(),
                self.events_tx.clone(),
                self.waker.clone(),
            ));
            runtime.spawn(announce_mcp_clients(
                data_dir,
                initial_mcp,
                self.events_tx.clone(),
                self.waker.clone(),
            ));
        }

        let accounts: Vec<(AccountId, String)> = self
            .app_state
            .accounts
            .iter()
            .map(|acct| (acct.id.clone(), acct.realm_url.clone()))
            .collect();
        let emit = self.vault_emitter();
        self.vault
            .spawn_credential_loads(accounts, &runtime, emit.clone());
        self.runtime = Some(runtime);
        self.media.mark_dirty();
        self.vault.retry_removals(self.runtime.as_ref(), emit);
    }

    fn vault_emitter(&self) -> impl Fn(VaultEvent) + Send + Sync + Clone + 'static {
        let events = self.events_tx.clone();
        let waker = self.waker.clone();
        move |event| send_event(&events, &waker, HostEvent::Vault(event))
    }

    fn spawn_supervisor(&mut self, id: &AccountId, client: AccountClient) {
        if self
            .vault
            .spawn_supervisor(id, client, self.runtime.as_ref(), self.signals_tx.as_ref())
        {
            // The old supervisor reports nothing for the requests it drops.
            self.media.forget_inflight(id);
        }
    }

    /// The event queue ID of the newest registration for `id`, once the supervisor has
    /// registered.
    pub fn last_queue_id(&self, id: &AccountId) -> Option<&str> {
        self.vault.last_queue_id(id)
    }

    /// Advances the model clock to `now_ms` (never backwards) and drops expired typing
    /// indicators, re-projecting the view when one went away. Returns whether any did. The
    /// typing wakeup is re-armed or cancelled either way, since the tick may also have sent
    /// this client's own typing `stop`.
    pub fn tick_now(&mut self, now_ms: u64) -> bool {
        let changed = self.tick(now_ms);
        if changed {
            self.sync_windows();
        }
        self.schedule_model_wakeup();
        changed
    }

    /// [`Self::tick_now`] without the view projection, which [`Self::poll_once`] does once
    /// for everything it applied.
    fn tick(&mut self, now_ms: u64) -> bool {
        let now_ms = now_ms.max(self.app_state.now_ms);
        let visible = |app: &AppState| (typing_entries(app), outbox_states(app));
        let before = visible(&self.app_state);
        self.reduce_and_run(ModelInput::Tick {
            now_ms,
            unix_secs: current_epoch_ms() / 1000,
        });
        visible(&self.app_state) != before
    }

    /// Keeps one timer that wakes the UI thread at the earliest deadline of the model: an incoming
    /// typing indicator expiring, this client's own typing going idle so the next tick sends
    /// `stop`, or the next attempt to send a message. Nothing is scheduled without a deadline, a
    /// deadline whose timer is still pending is not scheduled again, and a timer whose deadline no
    /// longer applies (another keystroke moved it, or typing stopped) is aborted.
    fn schedule_model_wakeup(&mut self) {
        let retries = self.app_state.accounts.iter();
        let deadline = earliest_typing_expiry(&self.app_state)
            .into_iter()
            .chain(retries.filter_map(next_outbox_retry))
            .min();
        // A finished timer for the same deadline was capped short of it, so it is re-armed.
        if let Some(deadline) = deadline
            && self.model_wakeup.is_armed(&deadline)
        {
            return;
        }
        self.model_wakeup.cancel();
        let Some(deadline) = deadline else {
            return;
        };
        // Measured against the real clock, plus 1 ms so the tick after the wakeup is past
        // the deadline even when `tick_now` moved the model clock ahead. Capped at an hour so
        // an extreme server typing expiry cannot overflow the timer's `Instant`.
        let delay = deadline
            .saturating_sub(elapsed_ms(self.started_at))
            .saturating_add(1)
            .min(MAX_MODEL_WAKEUP_MS);
        self.model_wakeup.arm_after(
            deadline,
            Duration::from_millis(delay),
            self.runtime.as_ref(),
            &self.waker,
        );
    }

    /// Records the local calendar day. Returns whether it changed since the last poll, in which
    /// case the message rows are marked for a redraw with their new dates.
    fn note_local_day(&mut self, day: (i32, u32, u32)) -> bool {
        let new_day = self.last_local_day.replace(day).is_some_and(|d| d != day);
        if new_day {
            self.for_each_window(|host| {
                host.view.messages_version = host.view.messages_version.wrapping_add(1);
            });
        }
        new_day
    }

    /// Runs one round of UI-thread work for all windows, whichever one's turn it is, and returns
    /// whether a view changed: advances the model clock, applies background results, drains the
    /// views' queued intents and attachments, re-projects the views, requests media for the open
    /// Conversations, and inserts decoded images.
    ///
    /// A round that only carried composer or edit-box text edits re-projects just the
    /// composer, so typing never rebuilds the sidebar or clones message rows.
    pub fn poll_once(&mut self) -> bool {
        self.in_window(None, Self::poll_round)
    }

    /// [`Self::poll_once`] with the main window's state.
    fn poll_round(&mut self) -> bool {
        let now = LocalTime::at(current_epoch_ms());
        let new_day = self.note_local_day((now.year, now.month, now.day));
        self.follow_reader();
        self.in_poll = true;
        // An idle tick changes nothing visible, so only expired typing counts as a change.
        let mut full = self.tick(elapsed_ms(self.started_at));
        // The windows the user did something in, and the Account each showed then.
        let mut acted_in: Vec<(Option<String>, Option<AccountId>)> = Vec::new();
        // Typed text goes first: a finished upload or send changes the Draft, and an edit handed
        // over after that would put the old text back.
        self.for_each_window(|host| {
            host.view.collect_pending_ui_intents();
            let pre = host.view.take_intents_matching(|intent| {
                matches!(
                    intent,
                    HostIntent::Ui(_)
                        | HostIntent::OpenOrgWindow(_)
                        | HostIntent::UserActivity
                        | HostIntent::MediaDirty
                )
            });
            let mut actions = Vec::new();
            let mut saw_activity = false;
            let mut new_windows = Vec::new();
            for intent in pre {
                match intent {
                    HostIntent::Ui(action) => {
                        saw_activity = true;
                        actions.push(action);
                    }
                    HostIntent::OpenOrgWindow(id) => new_windows.push(id),
                    HostIntent::UserActivity => saw_activity = true,
                    HostIntent::MediaDirty => host.media.mark_dirty(),
                    _ => {}
                }
            }
            if saw_activity {
                host.report_activity();
            }
            let here = (host.window.clone(), host.app_state.active_account.clone());
            let (acted, text_only) = host.apply_ui_actions(actions);
            if acted {
                acted_in.push(here);
                full |= !text_only;
            }
            for id in new_windows {
                host.request_window(&id);
                full = true;
            }
        });
        self.share_typed_text(&acted_in);
        let versions_before_events = self.messages_versions();
        while let Ok(event) = self.events_rx.try_recv() {
            full |= self.handle_event(event);
        }
        let events_touched_view = self.messages_versions() != versions_before_events;
        full |= self.collect_shared_requests();
        self.for_each_window(|host| {
            full |= host.dispatch_deferred_intents();
            host.ingest_seen();
            full |= host.mark_due_seen();
        });
        self.resume_shown_all_org_searches();
        self.in_poll = false;
        full |= self.presence_went_stale();
        full |= self.run_pending_all_org_searches();
        full |= self.poll_update_lifecycle();
        let mut changed = new_day || full || !acted_in.is_empty() || events_touched_view;
        if full {
            self.sync_windows();
        } else if !acted_in.is_empty() {
            self.for_each_window(|host| {
                if acted_in.iter().any(|(window, _)| *window == host.window) {
                    host.view.sync_composer_from_app_state(&host.app_state);
                }
            });
        }
        let mut previews_loaded = false;
        self.for_each_window(|host| previews_loaded |= host.load_wanted_dm_previews());
        if previews_loaded && !self.secondary_windows.is_empty() {
            // Another window may show the same Account.
            self.sync_windows();
        }
        changed |= previews_loaded;
        self.for_each_window(|host| {
            if let Some(action) = host.view.topic_starts_wanted() {
                host.reduce_and_run(ModelInput::Ui(action));
            }
        });
        changed |= self.continue_restore();
        self.for_each_window(|host| changed |= host.continue_seek());
        let recheck_seen = std::mem::take(&mut self.recheck_seen);
        let mut has_math = false;
        self.for_each_window(|host| {
            has_math |= host.view.has_math();
            let active = host.app_state.active_account.as_ref();
            if active.is_some_and(|id| recheck_seen.contains(id)) {
                host.view.recheck_visible_rows();
            }
            // Turning auto-mark-read on re-queues the rows on screen during the projection.
            host.ingest_seen();
            host.view.collect_pending_ui_intents();
            let dirty = host
                .view
                .take_intents_matching(|i| matches!(i, HostIntent::MediaDirty));
            if !dirty.is_empty() {
                host.media.mark_dirty();
            }
        });
        if has_math != self.had_math {
            // At rest nothing is typeset, so math that comes back has to end it.
            if has_math {
                self.math.hold();
            } else {
                self.math.rest();
            }
        }
        self.had_math = has_math;
        if self.media.retry_due_org_icons() {
            self.media.mark_dirty();
        }
        let mut icons_changed = false;
        // Text edits never change which images the messages reference.
        if full || self.media.is_dirty() {
            self.media.clear_dirty();
            let versions = self.messages_versions();
            self.for_each_window(Self::request_media);
            icons_changed |= self.request_org_icons();
            // A caption may have changed.
            changed |= self.messages_versions() != versions;
        }
        changed |= self.poll_pending_images();
        icons_changed |= self.media.poll_org_icons(&mut self.view.shared.org_icons);
        for outcome in self.media.poll_background() {
            changed |= self.on_background_decoded(outcome);
        }
        if icons_changed {
            self.share_with_windows();
            changed = true;
        }
        self.save_dirty_snapshots();
        self.schedule_model_wakeup();
        self.for_each_window(Self::schedule_seen_wakeup);
        self.schedule_presence_wakeup();
        changed
    }

    /// Projects the model into the view of every window.
    fn sync_windows(&mut self) {
        self.in_window(None, Self::share_with_windows);
        self.for_each_window(|host| host.view.sync_from_app_state(&host.app_state));
    }

    /// Applies the text typed and the actions queued in every window, before the main one switches
    /// to another Account or a window closes. Neither names the Account it was meant for.
    fn drain_all_windows(&mut self) {
        self.for_each_window(|host| {
            host.view.collect_pending_ui_intents();
            let actions = host
                .view
                .take_intents_matching(|i| matches!(i, HostIntent::Ui(_)))
                .into_iter()
                .filter_map(|i| match i {
                    HostIntent::Ui(action) => Some(action),
                    _ => None,
                })
                .collect();
            host.apply_ui_actions(actions);
        });
    }

    /// Dispatches all remaining queued intents on the current window in exact order.
    pub(super) fn dispatch_deferred_intents(&mut self) -> bool {
        let intents = self.view.drain_intents();
        if intents.is_empty() {
            return false;
        }
        let mut changed = false;
        let mut settings_batch = Vec::new();
        let mut deferred_scheme = None;
        for (idx, intent) in intents.iter().enumerate() {
            // A Start superseded by a later Cancel, Check, or Login in the same poll never opens
            // the browser.
            if matches!(intent, HostIntent::Sso(zui::SsoIntent::Start(_)))
                && intents[idx + 1..].iter().any(|later| {
                    matches!(
                        later,
                        HostIntent::Sso(zui::SsoIntent::Cancel | zui::SsoIntent::Check(_))
                            | HostIntent::Login(_)
                    )
                })
            {
                continue;
            }
            match intent.clone() {
                HostIntent::Settings(change) => settings_batch.push(change),
                HostIntent::Login(sub) => changed |= self.handle_login(sub),
                HostIntent::Sso(sso) => changed |= self.handle_sso_intent(sso),
                HostIntent::UrlScheme(action) => {
                    if self.sso.is_scheme_job_running() {
                        deferred_scheme = Some(action);
                    } else {
                        changed |= self.handle_scheme_action(action);
                    }
                }
                HostIntent::Update(update) => changed |= self.handle_update_intent(update),
                HostIntent::Upload(upload) => changed |= self.handle_upload(upload),
                HostIntent::SetBackgroundImage(path) => {
                    changed |= self.handle_set_background_image(path);
                }
                HostIntent::ClearBackgroundImage => {
                    changed |= self.handle_clear_background_image();
                }
                HostIntent::OpenUrl(raw) => changed |= self.handle_open_url(&raw),
                HostIntent::DownloadUpload(url) => changed |= self.handle_download_upload(&url),
                HostIntent::DismissDownloadNotice => {
                    if self.view.shared.download_notice.take().is_some() {
                        changed = true;
                    }
                }
                HostIntent::Ui(action) => {
                    let (acted, _) = self.apply_ui_actions(vec![action]);
                    changed |= acted;
                }
                HostIntent::OpenOrgWindow(id) => {
                    self.request_window(&id);
                    changed = true;
                }
                HostIntent::UserActivity => self.report_activity(),
                HostIntent::MediaDirty => self.media.mark_dirty(),
            }
        }
        if let Some(action) = deferred_scheme {
            self.view.push_intent(HostIntent::UrlScheme(action));
        }
        changed |= self.apply_settings_changes(&settings_batch);
        changed
    }

    /// Reads the previews the Inbox shows or searches that are still only in the cache, and projects
    /// the view again if it found any. Returns whether it did.
    fn load_wanted_dm_previews(&mut self) -> bool {
        let Some(id) = &self.app_state.active_account else {
            return false;
        };
        let Some(store) = self.vault.store(id) else {
            return false;
        };
        let account = self.app_state.accounts.iter_mut().find(|a| a.id == *id);
        let Some(acct) = account else {
            return false;
        };
        let dms = acct.take_deferred_dm_previews(&self.view.dm_previews_wanted());
        if dms.is_empty() {
            return false;
        }
        match store.load_dm_previews_of(&dms) {
            Ok(previews) if previews.is_empty() => return false,
            Ok(previews) => acct.fill_dm_previews(previews),
            Err(err) => {
                tracing::warn!(account = %id, error = %err, "could not read the cached DM previews");
                acct.put_back_deferred_dm_previews(dms);
                return false;
            }
        }
        self.view.sync_from_app_state(&self.app_state);
        true
    }

    /// Tells the active Account's supervisor that the user is at the keyboard, at most once every
    /// [`ACTIVITY_REPORT_INTERVAL`]. A window without focus gets no input worth reporting.
    fn report_activity(&mut self) {
        let Some(id) = self.app_state.active_account.clone() else {
            return;
        };
        if self.window_focused {
            self.vault.maybe_report_activity(&id);
        }
    }

    /// Whether the presence timer is due and a view shows something that time has changed since:
    /// somebody went idle or offline, or the Inbox says how long ago messages were sent. The
    /// caller has advanced the model clock.
    fn presence_went_stale(&mut self) -> bool {
        self.presence_wakeup.take_if_due(Instant::now())
            && (self.inbox_is_open() || self.shown_presence_changed())
    }

    /// Lets "Browse channels", open or not, offer a Channel again that the Account could not join. After a success it waits on, for the `subscription` event.
    fn note_join_result(
        &mut self,
        account: &AccountId,
        channel: ChannelId,
        joining: bool,
        result: &Result<(), String>,
    ) {
        if joining && result.is_err() {
            for view in self.views_of(account) {
                view.channel_join_failed(channel);
            }
        }
    }

    fn inbox_is_open(&self) -> bool {
        let inbox = |v: &PiluzViewState| matches!(v.active_view, Some(ActiveView::Inbox { .. }));
        inbox(&self.view) || self.parked_windows().any(|w| inbox(&w.view))
    }

    /// Keeps one timer that wakes the UI thread to look for people whose clients stopped
    /// reporting, which no event tells, and to age the times in the Inbox's list. Without the
    /// Inbox there is none while no Account is connected to an Organization with presence, and
    /// everyone shows as offline then.
    fn schedule_presence_wakeup(&mut self) {
        let shows_presence =
            |a: &AccountState| a.connection == ConnectionState::Connected && !a.presence_disabled;
        if !self.inbox_is_open() && !self.app_state.accounts.iter().any(shows_presence) {
            self.presence_wakeup.cancel();
            return;
        }
        if self.presence_wakeup.has_pending() {
            return;
        }
        let interval = self.presence_check_interval;
        self.presence_wakeup.arm_after(
            Instant::now() + interval,
            interval,
            self.runtime.as_ref(),
            &self.waker,
        );
    }

    fn handle_event(&mut self, event: HostEvent) -> bool {
        match event {
            HostEvent::Sync(account, signal) => self.on_signal(account, *signal),
            HostEvent::Vault(vault_event) => {
                match vault_event {
                    VaultEvent::ClientReady { account, client } => {
                        self.on_client_ready(&account, *client);
                    }
                    VaultEvent::CredentialsUnavailable { account, reason } => {
                        self.on_credentials_unavailable(&account, reason);
                    }
                    VaultEvent::LoginSucceeded(success) => {
                        self.finish_login(*success);
                    }
                    VaultEvent::LoginFailed(reason) => {
                        tracing::info!("sign-in failed");
                        self.fail_login(reason);
                    }
                    VaultEvent::RemovalFinished { account, completed } => {
                        if completed {
                            self.vault.forget_removals(&[account]);
                        }
                    }
                }
                true
            }
            HostEvent::NotificationClicked(link) => {
                if self.handle_deep_link(&link)
                    && self.allow_external_open
                    && !self.offline_scene
                    && !self.focuses_secondary_window()
                {
                    zplatform::bring_to_front();
                }
                true
            }
            HostEvent::NotificationReplied(reply) => {
                self.handle_notification_reply(&reply);
                false
            }
            HostEvent::DraftsWaiting => self.take_incoming_drafts(),
            HostEvent::McpClientsChanged(clients) => {
                if self.view.shared.mcp_clients != clients {
                    self.view.shared.mcp_clients = clients;
                    self.share_with_windows();
                    true
                } else {
                    false
                }
            }
            HostEvent::SsoChecked(checked) => {
                self.on_sso_checked(checked);
                true
            }
            HostEvent::SchemeUpdated(update) => {
                self.on_scheme_updated(update);
                true
            }
            HostEvent::UpdateChecked(result) => {
                self.on_update_checked(result);
                true
            }
            HostEvent::UpdateProgress { attempt, progress } => {
                self.on_update_progress(attempt, progress)
            }
            HostEvent::UpdateStaged { attempt, result } => self.on_update_staged(attempt, result),
            HostEvent::UpdateApplied(result) => {
                self.on_update_applied(result);
                true
            }
            HostEvent::MediaCached { account } => {
                let shown = self.is_shown(&account);
                self.media.on_media_cached(shown);
                false
            }
            HostEvent::PictureRead { account, result } => {
                self.on_picture_read(account, result);
                true
            }
            HostEvent::BackgroundRead {
                generation,
                from_picker,
                result,
            } => self.on_background_read(generation, from_picker, result),
            HostEvent::BackgroundDiskDone(result) => self.on_background_disk_done(result),
            HostEvent::FileRead {
                account,
                key,
                filename,
                result,
            } => {
                // The read took time: the Account may have lost its connection meanwhile.
                let online = self
                    .app_state
                    .account(&account)
                    .is_some_and(|a| a.connection == ConnectionState::Connected);
                let result = match result {
                    Ok(_) if !online => Err(OFFLINE_UPLOAD.to_owned()),
                    Ok(bytes) => {
                        let command = SyncCommand::UploadFile {
                            key: key.clone(),
                            filename: filename.clone(),
                            bytes,
                        };
                        if self.send_command(&account, command) {
                            return true;
                        }
                        Err(OFFLINE_UPLOAD.to_owned())
                    }
                    Err(reason) => {
                        tracing::info!(account = %account, "attachment refused before upload");
                        Err(reason)
                    }
                };
                self.reduce_and_run(ModelInput::FileUploaded {
                    account,
                    key,
                    filename,
                    result,
                });
                true
            }
        }
    }

    fn reduce_and_run(&mut self, input: ModelInput) {
        let fx = reduce(&mut self.app_state, input);
        self.run_effects(fx);
    }

    /// Starts uploading one file attached to a Draft. A file whose Account is gone is dropped.
    /// Each file is read on a blocking thread of the network runtime and comes back as
    /// [`HostEvent::FileRead`]. Only the file name, never the directory, is kept or sent.
    fn handle_upload(&mut self, upload: PendingUpload) -> bool {
        let PendingUpload {
            account: id,
            key,
            path,
        } = upload;
        let filename = upload_filename(&path);
        let Some(acct) = self.app_state.account(&id) else {
            tracing::info!(account = %id, "dropped an attachment of a removed account");
            return true;
        };
        let limit_mib = acct.max_file_upload_size_mib;
        let max_bytes = limit_mib.saturating_mul(1024 * 1024);
        let online =
            acct.connection == ConnectionState::Connected && self.vault.has_supervisor(&id);
        let runtime = self.runtime.as_ref().filter(|_| online);
        let Some(runtime) = runtime else {
            self.reduce_and_run(ModelInput::FileUploaded {
                account: id.clone(),
                key,
                filename,
                result: Err(OFFLINE_UPLOAD.to_owned()),
            });
            return true;
        };
        let events = self.events_tx.clone();
        let waker = self.waker.clone();
        let account = id.clone();
        let task_key = key.clone();
        runtime.spawn_blocking(move || {
            let result = read_upload(&path, max_bytes, limit_mib);
            send_event(
                &events,
                &waker,
                HostEvent::FileRead {
                    account,
                    key: task_key,
                    filename,
                    result,
                },
            );
        });
        self.reduce_and_run(ModelInput::UploadStarted {
            account: id.clone(),
            key,
        });
        true
    }

    fn on_signal(&mut self, id: AccountId, signal: SyncSignal) -> bool {
        let is_shown = self.is_shown(&id);
        let shows_all_orgs = self.shows_all_orgs_search();
        let rail_before = (!is_shown && !shows_all_orgs).then(|| {
            self.app_state
                .account(&id)
                .map(|a| (a.unread.total_unread_count(), a.realm_name.clone()))
        });
        let rail_changed = |host: &Self, id: &AccountId| {
            is_shown
                || shows_all_orgs
                || host
                    .app_state
                    .account(id)
                    .map(|a| (a.unread.total_unread_count(), a.realm_name.clone()))
                    != rail_before.as_ref().and_then(Clone::clone)
        };
        match signal {
            SyncSignal::Response(response) => {
                self.handle_account_response(id, response, rail_changed)
            }
            SyncSignal::FileUploaded {
                key,
                filename,
                result,
            } => {
                self.reduce_and_run(ModelInput::FileUploaded {
                    account: id,
                    key,
                    filename,
                    result,
                });
                true
            }
            SyncSignal::Registered {
                response,
                planned_replacement,
            } => {
                self.vault.set_last_queue_id(&id, response.queue_id.clone());
                self.view.shared.sign_in_required.remove(&id);
                for view in self.views_of(&id) {
                    view.clear_external_media_placeholders();
                }
                self.retry_media(&id);
                let fx = reduce(
                    &mut self.app_state,
                    ModelInput::QueueReset(QueueReset {
                        account: id.clone(),
                        register: response,
                        planned_replacement,
                    }),
                );
                self.save_realm_icon(&id);
                self.run_effects(fx);
                if !planned_replacement && let Some(store) = self.vault.store(&id) {
                    let acct = self.app_state.account(&id);
                    let open = acct.and_then(|a| a.active_conversation.as_ref());
                    prune_cache(&id, store, open);
                }
                true
            }
            SyncSignal::Event(envelope) => {
                self.on_event(id, envelope);
                true
            }
            SyncSignal::ConnectionState(state) => {
                if state == ConnectionState::Connected {
                    self.retry_media(&id);
                    self.recheck_seen.insert(id.clone());
                }
                // Connecting fetches again what failed before.
                self.reduce_and_run(ModelInput::ConnectionChanged(ConnectionChanged {
                    account: id,
                    state,
                }));
                true
            }
            SyncSignal::AuthFailed(error) => {
                self.on_auth_failed(&id, &error);
                true
            }
            SyncSignal::MediaFetched { url, result } => {
                let mut download_changed = self.finish_pending_download(&id, &url, &result);
                let is_shown = self.is_shown(&id);
                let async_cache = self.runtime.is_some();
                let outcome = self.media.on_fetched(
                    &id,
                    url,
                    result,
                    is_shown,
                    async_cache,
                    &mut self.view.shared.org_icons,
                );
                if let Some(write) = outcome.disk_write
                    && let Some(runtime) = &self.runtime
                {
                    let events = self.events_tx.clone();
                    let waker = self.waker.clone();
                    runtime.spawn_blocking(move || {
                        match write.cache.put(&write.url, &write.bytes) {
                            Ok(()) => {
                                send_event(
                                    &events,
                                    &waker,
                                    HostEvent::MediaCached {
                                        account: write.account,
                                    },
                                );
                            }
                            Err(err) => {
                                tracing::warn!(error = %err, "media cache write failed");
                            }
                        }
                    });
                }
                if let Some((url, dims)) = outcome.dimensions {
                    for view in self.views_of(&id) {
                        view.note_media_dimensions(&url, dims);
                    }
                }
                if let Some(url) = outcome.view_unavailable {
                    self.image_unavailable(&id, &url);
                }
                download_changed |= outcome.icon_removed;
                if download_changed && !self.secondary_windows.is_empty() {
                    self.sync_windows();
                }
                download_changed
            }
            SyncSignal::QueueExpired => {
                tracing::info!(account = %id, "event queue expired; re-registering");
                // The supervisor dropped its fetches without reporting them.
                self.media.forget_inflight(&id);
                false
            }
            SyncSignal::Error(summary) => {
                tracing::warn!(account = %id, error = %summary, "sync error");
                false
            }
            SyncSignal::PresenceUpdated { response } => {
                // Servers that ignore `slim_presence` key them by email address.
                let presences: BTreeMap<UserId, UserPresence> = response
                    .presences
                    .into_iter()
                    .filter_map(|(key, dto)| Some((UserId(key.parse().ok()?), dto.into())))
                    .collect();
                let (offset_before, any_presence_diff) = if is_shown {
                    match self.app_state.account(&id) {
                        Some(acct) => (
                            acct.server_clock_offset_secs,
                            presences
                                .iter()
                                .any(|(uid, p)| acct.presence.get(uid) != Some(p)),
                        ),
                        None => (None, true),
                    }
                } else {
                    (None, false)
                };
                self.reduce_and_run(ModelInput::PresenceUpdated {
                    account: id.clone(),
                    presences,
                    server_timestamp: response.server_timestamp,
                });
                let offset_changed = is_shown
                    && self.app_state.account(&id).is_some_and(|acct| {
                        match (offset_before, acct.server_clock_offset_secs) {
                            (None, Some(_)) => true,
                            (Some(a), Some(b)) => a.abs_diff(b) >= 1,
                            _ => false,
                        }
                    });
                is_shown && (any_presence_diff || offset_changed)
            }
        }
    }

    /// Applies one [`AccountResponse`] (either from `zsync` or synthesized offline), handling
    /// host-side side effects (cached-history fallback, fresh-Account auto-open, failed
    /// notification reply alerts, and join button reset).
    fn handle_account_response(
        &mut self,
        id: AccountId,
        response: AccountResponse,
        rail_changed: impl FnOnce(&Self, &AccountId) -> bool,
    ) -> bool {
        match response {
            AccountResponse::ReplyFinished {
                conversation,
                result,
            } => {
                if result.is_err() {
                    // The server's error may name the Channel, so it is not logged.
                    tracing::info!(account = %id, "a notification reply failed");
                    self.announce_failed_reply(&id, &conversation);
                }
                false
            }
            AccountResponse::TopicsLoaded { channel_id, topics } => {
                let newest = topics
                    .iter()
                    .max_by_key(|t| t.max_message_id)
                    .map(|t| ConversationKey::channel_topic(channel_id, t.name.clone()));
                self.reduce_and_run(ModelInput::Response {
                    account: id.clone(),
                    response: AccountResponse::TopicsLoaded { channel_id, topics },
                });
                // A fresh Account has nothing open yet: open its newest Topic so its last page of
                // messages loads without a click. A virtual view opened meanwhile is left alone.
                let idle = self
                    .app_state
                    .account(&id)
                    .is_some_and(|a| a.active_view.is_none());
                if idle && let Some(conv) = newest {
                    self.in_window_showing(&id, |host| host.open_conversation(conv));
                }
                rail_changed(self, &id)
            }
            AccountResponse::HistoryLoaded { .. } => {
                self.reduce_and_run(ModelInput::Response {
                    account: id.clone(),
                    response,
                });
                self.note_page(&id);
                rail_changed(self, &id)
            }
            AccountResponse::HistoryFailed {
                conversation,
                before_id,
                error,
            } => {
                tracing::debug!(account = %id, error = %error, "history fetch failed");
                if let Some(before_id) = before_id {
                    self.load_older_cached(&id, &conversation, before_id);
                }
                self.reduce_and_run(ModelInput::Response {
                    account: id.clone(),
                    response: AccountResponse::HistoryFailed {
                        conversation,
                        before_id,
                        error,
                    },
                });
                self.note_page(&id);
                rail_changed(self, &id)
            }
            AccountResponse::FeedFailed { ref error, .. } => {
                tracing::debug!(account = %id, error = %error, "feed fetch failed");
                self.reduce_and_run(ModelInput::Response {
                    account: id,
                    response,
                });
                true
            }
            AccountResponse::TopicStartFailed { ref error, .. } => {
                tracing::debug!(account = %id, error = %error, "first message of a topic failed");
                self.reduce_and_run(ModelInput::Response {
                    account: id,
                    response,
                });
                true
            }
            AccountResponse::TopicsFailed { ref error, .. } => {
                tracing::debug!(account = %id, error = %error, "topics fetch failed");
                self.reduce_and_run(ModelInput::Response {
                    account: id.clone(),
                    response,
                });
                rail_changed(self, &id)
            }
            AccountResponse::RecentDmsLoaded { .. } => {
                self.reduce_and_run(ModelInput::Response {
                    account: id.clone(),
                    response,
                });
                rail_changed(self, &id)
            }
            AccountResponse::RecentDmsFailed { ref error } => {
                tracing::warn!(account = %id, error = %error, "recent DMs fetch failed");
                self.reduce_and_run(ModelInput::Response {
                    account: id.clone(),
                    response,
                });
                rail_changed(self, &id)
            }
            AccountResponse::AllOrgSearchFetchFailed { ref error, .. } => {
                tracing::warn!(account = %id, %error, "the server did not answer a search");
                self.reduce_and_run(ModelInput::Response {
                    account: id,
                    response,
                });
                true
            }
            AccountResponse::ChannelSubscriptionFinished {
                channel_id,
                subscribed,
                ref result,
            } => {
                self.note_join_result(&id, channel_id, subscribed, result);
                self.reduce_and_run(ModelInput::Response {
                    account: id,
                    response,
                });
                true
            }
            other => {
                self.reduce_and_run(ModelInput::Response {
                    account: id,
                    response: other,
                });
                true
            }
        }
    }

    /// Applies one server event and updates any host-level caches affected by it.
    fn on_event(&mut self, id: AccountId, envelope: ZulipEventEnvelope) {
        let is_realm_event = matches!(envelope.event, ZulipEvent::Realm(_));
        let clears_external_media = matches!(
            envelope.event,
            ZulipEvent::RealmEmoji(_) | ZulipEvent::RealmUser(_)
        );
        self.reduce_and_run(ModelInput::Server(id.clone(), envelope));
        if is_realm_event {
            self.save_realm_icon(&id);
        }
        if clears_external_media {
            for view in self.views_of(&id) {
                view.clear_external_media_placeholders();
            }
        }
    }

    /// Lets images that failed for a passing reason be requested again.
    fn retry_media(&mut self, id: &AccountId) {
        self.media.retry_account(id);
    }

    /// Whether a supervisor of the Account is running.
    fn is_supervised(&self, id: &AccountId) -> bool {
        self.vault.is_supervised(id)
    }

    /// Connects the Account with the credentials saved for it, unless the user signed in again or
    /// removed it while they were being read.
    fn on_client_ready(&mut self, id: &AccountId, client: AccountClient) {
        if !self.vault.contains(id) || self.is_supervised(id) {
            tracing::debug!(account = %id, "ignoring saved credentials that were read too late");
            return;
        }
        self.spawn_supervisor(id, client);
    }

    /// Has the view ask to sign in to the Account again, unless the user already did while its
    /// credentials were being read.
    fn on_credentials_unavailable(&mut self, id: &AccountId, reason: SignInReason) {
        if !self.is_supervised(id) {
            self.require_sign_in(id, reason);
        }
    }

    fn require_sign_in(&mut self, id: &AccountId, reason: SignInReason) {
        if let Some(acct) = self.app_state.account(id) {
            let prompt = SignInPrompt {
                realm_url: acct.realm_url.clone(),
                reason,
            };
            self.view.shared.sign_in_required.insert(id.clone(), prompt);
        }
    }

    /// The server refused the stored API key, and the supervisor stopped for good. Forgets it
    /// and has the view ask to sign in again.
    fn on_auth_failed(&mut self, id: &AccountId, error: &str) {
        // A supervisor started since, by signing in again, is not the one that failed.
        if self.is_supervised(id) || !self.vault.contains(id) {
            return;
        }
        tracing::warn!(account = %id, error = %error, "the server refused the stored sign-in");
        self.vault.clear_supervisor(id);
        self.media.forget_inflight(id);
        self.require_sign_in(id, SignInReason::AuthRejected);
    }

    /// Carries out model effects: fetches and writes go to the supervisor, Drafts, settings,
    /// and `*Local` effects to the Account's cache, notifications and the badge to the
    /// platform backends. A write or fetch that finds no supervisor fails at once, so the model
    /// never waits on a result that cannot come.
    fn run_effects(&mut self, fx: Vec<Effect>) {
        let senders = notification_senders(&fx);
        let mut emptied = Vec::new();
        for effect in fx {
            match effect {
                Effect::Request { account, request } => {
                    if let AccountRequest::FetchHistory {
                        conversation,
                        query,
                    } = &request
                        && !matches!(query.anchor, Anchor::Message(_))
                        && self.shows_nothing_of(&account, conversation)
                    {
                        emptied.push((account.clone(), conversation.clone()));
                    }
                    if !self.send_command(&account, SyncCommand::Request(request.clone()))
                        && let Some(response) =
                            request.into_offline_failure(OFFLINE_FETCH, OFFLINE_WRITE)
                    {
                        self.handle_account_response(account, response, |_, _| false);
                    }
                }
                Effect::PersistDraft { account, key, text } => {
                    self.with_store(&account, "save draft", |s| {
                        s.save_draft_debounced(&key, &text)
                    });
                }
                Effect::ClearDraft { account, key } => {
                    self.with_store(&account, "clear draft", |s| s.clear_draft(&key));
                }
                Effect::SaveOutboxEntry { account, entry } => {
                    self.with_outbox(&account, "save a message to send", |o| o.save(&entry));
                }
                Effect::DeleteOutboxEntry { account, local_id } => {
                    self.with_outbox(&account, "forget a sent message", |o| o.delete(&local_id));
                }
                Effect::UploadAvatar { account, path } => self.start_avatar_upload(account, path),
                Effect::OpenedConversation {
                    account,
                    conversation,
                } => {
                    self.remember_open(&account, &conversation);
                    self.media.mark_dirty();
                }
                Effect::FetchMedia { account, url } => {
                    self.send_command(&account, SyncCommand::FetchMedia { url });
                }
                Effect::PersistMessages {
                    account,
                    messages,
                    views,
                } => {
                    self.persist_messages(&account, &messages, &views);
                }
                Effect::ReconcileCachedMessages {
                    account,
                    conversation,
                    messages,
                    views,
                    found_oldest,
                    found_newest,
                    keep_live_ids,
                } => {
                    let Some(realm_url) = self
                        .app_state
                        .account(&account)
                        .map(|a| a.realm_url.clone())
                    else {
                        continue;
                    };
                    let rows = stored_rows(&messages, &views, &realm_url);
                    self.with_store(&account, "reconcile cached messages", |store| {
                        store.reconcile_conversation_messages(
                            &conversation,
                            &rows,
                            found_oldest,
                            found_newest,
                            &keep_live_ids,
                        )
                    });
                }
                // Runs before the `PersistMessages` that follows, which stores the page.
                Effect::ReconcileConversationRange {
                    account,
                    conversation,
                    kept_ids,
                    min_id,
                    before_id,
                    found_oldest,
                    live_ids,
                } => self.with_store(&account, "reconcile an older page", |store| {
                    store
                        .reconcile_conversation_range(
                            &conversation,
                            &kept_ids,
                            min_id,
                            Some(before_id),
                            found_oldest,
                            &live_ids,
                        )
                        .map(|_| ())
                }),
                Effect::SetConversationFoundOldest {
                    account,
                    conversation,
                    oldest_message_id,
                } => self.with_store(&account, "save the history state", |store| {
                    store.set_conversation_found_oldest(&conversation, oldest_message_id)
                }),
                Effect::PersistSidebarChange { account, change } => {
                    self.persist_sidebar_change(&account, change);
                }
                Effect::DeleteMessagesLocal {
                    account,
                    message_ids,
                } => self.with_store(&account, "delete cached messages", |store| {
                    store.delete_messages(&message_ids)
                }),
                Effect::UpdateMessageLocal { account, update } => {
                    self.with_store(&account, "update a cached message", |store| {
                        store.update_message_content(
                            update.message_id,
                            &update.content_html,
                            &update.plain_text,
                            update.last_edit_timestamp,
                            update.rendering_only,
                        )
                    });
                }
                Effect::MoveMessagesLocal {
                    account,
                    message_ids,
                    conversation,
                } => self.with_store(&account, "move cached messages", |store| {
                    store.move_messages(&message_ids, &conversation)
                }),
                Effect::UpdateMessageFlagsLocal {
                    account,
                    message_ids,
                    all,
                    op,
                    flag,
                } => self.with_store(&account, "update cached flags", |store| {
                    store.update_message_flags(&message_ids, all, op == FlagOp::Add, &flag)
                }),
                Effect::UpdateReactionLocal {
                    account,
                    message_id,
                    add,
                    user_id,
                    emoji_name,
                    emoji_code,
                    reaction_type,
                } => self.with_store(&account, "update a cached reaction", |store| {
                    store.update_message_reaction(
                        message_id,
                        add,
                        &reaction_type,
                        &emoji_code,
                        &emoji_name,
                        user_id,
                    )
                }),
                Effect::AppendSubmessageLocal {
                    account,
                    submessage,
                } => {
                    let stored = stored_submessage(submessage);
                    self.with_store(&account, "cache a widget event", |store| {
                        store.append_submessage(&stored)
                    });
                }
                Effect::SearchLocal { account, query } => {
                    let messages = self.search_local(&account, &query);
                    self.reduce_and_run(ModelInput::LocalSearchLoaded {
                        account,
                        query,
                        messages,
                    });
                }
                Effect::SearchAllOrganizations { search, reread } => {
                    if self.in_poll {
                        // A burst of events can ask for the same search many times.
                        self.pending_all_org_searches
                            .retain(|(waiting, _)| waiting.viewer != search.viewer);
                        self.pending_all_org_searches.push((search, reread));
                    } else {
                        self.run_all_org_search(search, reread);
                    }
                }
                Effect::PersistDmInboxFlags { account, flags } => {
                    match serde_json::to_string(&flags) {
                        Ok(json) => {
                            self.with_store(&account, "save DM inbox flags", |store| {
                                store.set_sync_value(DM_INBOX_FLAGS_KEY, &json)
                            });
                        }
                        Err(err) => {
                            tracing::warn!(account = %account, error = %err, "could not serialize DM inbox flags");
                        }
                    }
                }
                Effect::PersistAutoMarkRead { account, enabled } => {
                    let value = if enabled { "1" } else { "0" };
                    self.with_store(&account, "save the auto-mark-read setting", |store| {
                        store.set_sync_value(AUTO_MARK_READ_KEY, value)
                    });
                    if !enabled {
                        self.for_each_window(|host| {
                            // The view's queue belongs to the active Account, the host's to the
                            // one it names.
                            let owns_queue = host.app_state.active_account.as_ref()
                                == Some(&account)
                                || host.pending_seen.as_ref().is_some_and(|p| p.0 == account);
                            if owns_queue {
                                host.clear_pending_seen();
                            }
                        });
                    }
                }
                Effect::SetTrayBadge { count } => {
                    if let Err(err) = self.tray.set_badge_count(count) {
                        tracing::debug!(error = %err, "could not set the tray badge");
                    }
                }
                Effect::Notify {
                    account,
                    conversation,
                    message_id,
                } => {
                    if let Some(req) =
                        self.notification_request(&account, &conversation, message_id, &senders)
                    {
                        self.post_notification(&account, req);
                    }
                }
            }
        }
        // Last, so that the rows this batch deleted or moved are not read back.
        for (account, conversation) in emptied {
            self.load_cached_messages(&account, &conversation, None);
        }
    }

    /// Whether `conv` is open in the Account with no messages loaded, as after jumping to the
    /// latest ones. A detached window waits for an older page instead, which the newest cached
    /// messages would displace.
    fn shows_nothing_of(&self, id: &AccountId, conv: &ConversationKey) -> bool {
        self.app_state.account(id).is_some_and(|a| {
            !a.detached_from_live
                && a.messages.conversation.as_ref() == Some(conv)
                && a.messages.is_empty()
        })
    }

    /// Queues one changed sidebar row (or coalesced snapshot request) for the store's writer
    /// thread.
    fn persist_sidebar_change(&mut self, id: &AccountId, change: SidebarChange) {
        if matches!(change, SidebarChange::RequestSnapshot) {
            self.mark_snapshot_dirty(id.clone());
            return;
        }
        // An archived Channel loses its Topic list along with its place in the sidebar, and
        // removing the row is what drops the cached Topics.
        let drops_topics = match &change {
            SidebarChange::UpsertChannel(channel) => self
                .app_state
                .account(id)
                .is_some_and(|a| a.topics.get(&channel.id).is_none_or(Vec::is_empty)),
            _ => false,
        };
        self.with_store(id, "cache a sidebar change", |store| match change {
            SidebarChange::UpsertUser(user) => store.upsert_user(&user),
            SidebarChange::RemoveUser(id) => store.remove_user(id),
            SidebarChange::UpsertChannel(channel) => {
                if drops_topics {
                    store.remove_channel(channel.id)?;
                }
                store.upsert_channel(&channel)
            }
            SidebarChange::RemoveChannel(id) => store.remove_channel(id),
            SidebarChange::UpsertTopicMeta(channel, topic) => {
                store.upsert_topic_meta(channel, &topic)
            }
            SidebarChange::ReplaceChannelTopics(channel, list) => {
                store.queue_replace_channel_topics(channel, list)
            }
            SidebarChange::UpsertDm {
                user_ids,
                max_message_id,
            } => store.upsert_dm_meta(&CachedDmConversation {
                user_ids,
                max_message_id,
            }),
            SidebarChange::SetTopicPolicy {
                channel_id,
                topic,
                policy,
            } => store.upsert_user_topic_policy(channel_id, &topic, policy),
            SidebarChange::UpsertCustomEmoji(emoji) => store.upsert_custom_emoji(&emoji),
            SidebarChange::RequestSnapshot => Ok(()),
        });
    }

    /// Runs one write on the Account's cache and logs a failure with the Account ID and the
    /// store error only.
    fn with_store(
        &mut self,
        id: &AccountId,
        what: &'static str,
        write: impl FnOnce(&mut AccountStore) -> Result<(), zstore::StoreError>,
    ) {
        let Some(store) = self.vault.store_mut(id) else {
            return;
        };
        if let Err(err) = write(store) {
            tracing::warn!(account = %id, error = %err, "could not {what}");
        }
    }

    /// [`Self::with_store`] for the outbox. A message that cannot be saved is still sent.
    fn with_outbox(
        &mut self,
        id: &AccountId,
        what: &'static str,
        write: impl FnOnce(&mut OutboxStore) -> Result<(), StoreError>,
    ) {
        let Some(outbox) = self.vault.outbox_mut(id) else {
            return;
        };
        if let Err(err) = write(outbox) {
            tracing::warn!(account = %id, error = %err, "could not {what}");
        }
    }

    /// Hands `command` to the Account's supervisor. Returns false when there is none or it
    /// has stopped, in which case the command is dropped.
    fn send_command(&mut self, id: &AccountId, command: SyncCommand) -> bool {
        self.vault.send_command(id, command)
    }

    fn persist_messages(&mut self, id: &AccountId, messages: &[MessageDto], views: &[MessageView]) {
        let Some(realm_url) = self.app_state.account(id).map(|a| a.realm_url.clone()) else {
            return;
        };
        let rows = stored_rows(messages, views, &realm_url);
        self.with_store(id, "cache messages", |store| store.upsert_messages(&rows));
    }

    /// The notification for a new message, or `None` when the user is already looking at its
    /// Conversation in any window. Message text is never included: the body names only the sender.
    fn notification_request(
        &self,
        account: &AccountId,
        conversation: &ConversationKey,
        message_id: MessageId,
        senders: &BTreeMap<(AccountId, MessageId), String>,
    ) -> Option<NotificationRequest> {
        let acct = self.app_state.account(account)?;
        if acct.active_conversation.as_ref() == Some(conversation) && self.is_watched(account) {
            return None;
        }
        let sender = acct
            .messages
            .get(message_id)
            .map(|m| m.sender_name.clone())
            .or_else(|| senders.get(&(account.clone(), message_id)).cloned())
            .filter(|name| !name.trim().is_empty());
        let (title, body) = match conversation {
            ConversationKey::ChannelTopic { .. } => {
                let body = match &sender {
                    Some(name) => format!("New message from {name}"),
                    None => "New message".to_owned(),
                };
                (None, body)
            }
            ConversationKey::DirectMessage(_) => {
                let body = match &sender {
                    Some(name) => format!("New direct message from {name}"),
                    None => "New direct message".to_owned(),
                };
                (sender, body)
            }
        };
        Some(self.conversation_notification(acct, conversation, title, body))
    }

    /// A notification about `conversation` that opens it, takes a reply, and replaces an earlier
    /// one about it. `title` stands in for the name of the Conversation.
    fn conversation_notification(
        &self,
        acct: &AccountState,
        conversation: &ConversationKey,
        title: Option<String>,
        body: String,
    ) -> NotificationRequest {
        let name = match conversation {
            ConversationKey::ChannelTopic { channel_id, topic } => {
                let channel = acct
                    .channels
                    .get(channel_id)
                    .map_or("channel", |c| c.name.as_str());
                let label = if topic.is_empty() {
                    EMPTY_TOPIC_LABEL
                } else {
                    topic.as_str()
                };
                format!("#{channel} › {label}")
            }
            ConversationKey::DirectMessage(_) => "Direct message".to_owned(),
        };
        let title = title.unwrap_or(name);
        let title = if self.app_state.accounts.len() > 1 && !acct.realm_name.is_empty() {
            format!("{}: {title}", acct.realm_name)
        } else {
            title
        };
        let deep_link = Some(conversation_link(&acct.id, conversation));
        NotificationRequest {
            title,
            body,
            tag: deep_link.clone(),
            deep_link,
            reply_label: Some(self.view.notification_reply_label().to_owned()),
        }
    }

    /// Shows `req` unless the user muted notifications.
    fn post_notification(&self, account: &AccountId, req: NotificationRequest) {
        if self.settings.prefs.notifications_muted {
            return;
        }
        if let Err(err) = self.notifier.notify(req) {
            tracing::debug!(account = %account, error = %err, "could not show a notification");
        }
    }

    /// Says that a reply typed into a notification about `conversation` was not sent. The text is
    /// not repeated.
    fn announce_failed_reply(&self, account: &AccountId, conversation: &ConversationKey) {
        if let Some(acct) = self.app_state.account(account) {
            let body = self.view.notification_reply_failed().to_owned();
            let req = self.conversation_notification(acct, conversation, None, body);
            self.post_notification(account, req);
        }
    }

    fn take_incoming_drafts(&mut self) -> bool {
        let Some(data_dir) = self.vault.data_dir().map(Path::to_path_buf) else {
            return false;
        };
        let files = zstore::incoming_draft_files(&data_dir).unwrap_or_else(|err| {
            tracing::warn!(error = %err, "could not list incoming drafts");
            Vec::new()
        });
        let mut changed = false;
        for file in files {
            let draft = match zstore::read_incoming_draft(&file) {
                Ok(draft) => draft,
                Err(err) if !matches!(err, StoreError::Json(_)) => {
                    tracing::warn!(error = %err, "could not read an incoming draft");
                    continue;
                }
                Err(err) => {
                    tracing::warn!(error = %err, "set aside an incoming draft that is not valid");
                    if let Err(err) = zstore::set_aside_incoming_draft(&file) {
                        tracing::warn!(error = %err, "could not set aside an incoming draft");
                    }
                    continue;
                }
            };
            let IncomingDraft {
                account,
                conversation,
                text,
                send_before_unix_ms,
            } = draft;
            if !self.vault.contains(&account) {
                tracing::warn!(account = %account, "an incoming draft waits for an account that is not open");
                continue;
            }
            if send_before_unix_ms.is_some_and(|limit| current_epoch_ms() <= limit) {
                match zstore::claim_incoming_draft(&file) {
                    Ok(true) => {
                        self.reduce_and_run(ModelInput::MessageReceived {
                            account,
                            conversation,
                            text,
                        });
                        changed = true;
                    }
                    Ok(false) => tracing::info!("an agent withdrew its message"),
                    Err(err) => {
                        tracing::warn!(account = %account, error = %err, "did not send a message that could not be claimed");
                    }
                }
                continue;
            }
            self.reduce_and_run(ModelInput::DraftReceived(DraftLoaded {
                account: account.clone(),
                key: DraftKey::Conversation(conversation.clone()),
                text,
            }));
            changed = true;
            let saved = self
                .vault
                .store(&account)
                .map_or(Ok(()), |store| store.flush_drafts());
            if let Err(err) = saved.and_then(|()| Ok(std::fs::remove_file(&file)?)) {
                tracing::warn!(account = %account, error = %err, "could not finish taking an incoming draft");
            }
            self.announce_received_draft(&account, &conversation);
        }
        changed
    }

    fn announce_received_draft(&self, account: &AccountId, conversation: &ConversationKey) {
        let on_screen = self.window_focused
            && self.app_state.active_account.as_ref() == Some(account)
            && self
                .app_state
                .account(account)
                .is_some_and(|acct| acct.active_conversation.as_ref() == Some(conversation));
        if !on_screen && let Some(acct) = self.app_state.account(account) {
            let body = self.view.notification_draft_received().to_owned();
            let req = self.conversation_notification(acct, conversation, None, body);
            self.post_notification(account, req);
        }
    }

    /// Offline search: the newest cached messages that `query` finds, from any Conversation. A store
    /// error yields no results and is logged without its text, since SQLite's FTS5 errors can quote
    /// query tokens.
    fn search_local(&self, id: &AccountId, query: &str) -> Vec<MessageView> {
        let Some(acct) = self.app_state.account(id) else {
            return Vec::new();
        };
        self.search_store(acct, query, HISTORY_PAGE as usize, &[])
            .unwrap_or_default()
            .iter()
            .map(|m| stored_to_view(m, &acct.realm_url))
            .collect()
    }

    /// The newest `limit` messages in the cache of `acct` that `query` finds, and those with the IDs
    /// `reread` whether it finds them or not. `None` when the cache did not open or cannot be
    /// searched. Channel and user names in `query` are those of `acct`.
    fn search_store(
        &self,
        acct: &AccountState,
        query: &str,
        limit: usize,
        reread: &[MessageId],
    ) -> Option<Vec<StoredMessage>> {
        let store = self.vault.store(&acct.id)?;
        let parsed = parse_search_query(query, acct);
        let found = store
            .search_messages(&parsed, acct, limit)
            .and_then(|mut found| {
                let known: BTreeSet<MessageId> = found.iter().map(|m| m.id).collect();
                let missing: Vec<_> = reread
                    .iter()
                    .copied()
                    .filter(|id| !known.contains(id))
                    .collect();
                found.extend(store.load_messages_by_id(&missing)?);
                Ok(found)
            });
        if found.is_err() {
            tracing::warn!(account = %acct.id, "local search failed");
        }
        found.ok()
    }

    /// Runs the searches that [`Self::poll_once`] put off, each once. Returns whether there were
    /// any.
    fn run_pending_all_org_searches(&mut self) -> bool {
        let pending = std::mem::take(&mut self.pending_all_org_searches);
        let any = !pending.is_empty();
        for (search, reread) in pending {
            // The user may have left the search since, or removed the Account.
            if search.viewer(&self.app_state).is_some() {
                self.run_all_org_search(search, reread);
            }
        }
        any
    }

    fn run_all_org_search(&mut self, search: AllOrgSearch, reread: Vec<(AccountId, MessageId)>) {
        #[cfg(test)]
        {
            self.all_org_searches += 1;
        }
        let (hits, skipped_accounts) = self.search_all_orgs(&search.query, &reread);
        self.reduce_and_run(ModelInput::AllOrganizationsSearchLoaded {
            search,
            reread,
            hits,
            skipped_accounts,
        });
    }

    /// Searches every Account's cache for `query`, reads the messages in `reread` again, and returns
    /// the newest [`ALL_ORGS_SEARCH_LIMIT`] of them all, newest first, and the Accounts whose cache
    /// did not open or cannot be searched.
    fn search_all_orgs(
        &self,
        query: &str,
        reread: &[(AccountId, MessageId)],
    ) -> (Vec<CrossOrgHit>, Vec<AccountId>) {
        let mut rows: Vec<(&AccountState, StoredMessage)> = Vec::new();
        let mut skipped = Vec::new();
        for acct in &self.app_state.accounts {
            let own = reread.iter().filter(|(id, _)| *id == acct.id);
            let own: Vec<MessageId> = own.map(|(_, message)| *message).collect();
            match self.search_store(acct, query, ALL_ORGS_SEARCH_LIMIT, &own) {
                Some(found) => rows.extend(found.into_iter().map(|m| (acct, m))),
                None => skipped.push(acct.id.clone()),
            }
        }
        rows.sort_by(|(a, m), (b, n)| (n.timestamp, n.id, &b.id).cmp(&(m.timestamp, m.id, &a.id)));
        // Only the rows that are kept have their HTML parsed.
        rows.truncate(ALL_ORGS_SEARCH_LIMIT);
        let hits = rows
            .iter()
            .map(|(acct, m)| {
                let mut message = stored_to_view(m, &acct.realm_url);
                // A cached row keeps the name its sender had when it was stored.
                if let Some(user) = acct.users.get(&m.sender_id)
                    && !user.full_name.is_empty()
                {
                    message.sender_name.clone_from(&user.full_name);
                }
                CrossOrgHit {
                    account_id: acct.id.clone(),
                    message,
                }
            })
            .collect();
        (hits, skipped)
    }

    /// Takes the messages the view queued as seen into the debounce queue. Messages seen
    /// while the window is in the background, or with auto-mark-read off, are dropped.
    fn ingest_seen(&mut self) {
        let seen = self.view.drain_seen_messages();
        if !seen.is_empty() && self.window_focused && !self.is_looking_for_place() {
            self.queue_seen(seen);
        }
    }

    /// Drops every message waiting to be marked read, in the host and in the view, and its
    /// timer. Run before the active Account changes, on blur, and on shutdown.
    fn clear_pending_seen(&mut self) {
        self.pending_seen = None;
        self.seen_wakeup.cancel();
        self.view.pending_seen_messages.clear();
    }

    /// Marks the debounce queue read once it is due, if the window is still focused on its
    /// Account with auto-mark-read on. Returns whether any were marked.
    fn mark_due_seen(&mut self) -> bool {
        let due = self
            .pending_seen
            .as_ref()
            .is_some_and(|(_, _, deadline)| Instant::now() >= *deadline);
        let mut marked = false;
        if due && let Some((account, ids, _)) = self.pending_seen.take() {
            let wanted = self.window_focused
                && self.app_state.active_account.as_ref() == Some(&account)
                && self
                    .app_state
                    .account(&account)
                    .is_some_and(|a| a.auto_mark_read);
            if wanted {
                self.reduce_and_run(ModelInput::Ui(UiAction::MarkMessagesRead(ids)));
                marked = true;
            }
        }
        marked
    }

    /// Adds `seen` to the pending queue of the active Account and restarts the debounce when
    /// that added a message. A queue left from another Account is dropped.
    fn queue_seen(&mut self, seen: Vec<MessageId>) {
        let Some(account) = self.app_state.active_account.clone() else {
            return;
        };
        if !self
            .app_state
            .account(&account)
            .is_some_and(|a| a.auto_mark_read)
        {
            return;
        }
        let deadline = Instant::now() + self.seen_debounce;
        let (ids, due, mut restart) = match &mut self.pending_seen {
            Some((queued_for, ids, due)) if *queued_for == account => (ids, due, false),
            pending => {
                let fresh = pending.insert((account, Vec::new(), deadline));
                (&mut fresh.1, &mut fresh.2, true)
            }
        };
        for id in seen {
            if !ids.contains(&id) {
                ids.push(id);
                restart = true;
            }
        }
        if restart {
            *due = deadline;
        }
    }

    /// Keeps one timer that wakes the UI thread just after the pending seen messages are due.
    fn schedule_seen_wakeup(&mut self) {
        let deadline = self.pending_seen.as_ref().map(|p| p.2);
        if let Some(deadline) = deadline
            && self.seen_wakeup.is_armed(&deadline)
        {
            return;
        }
        self.seen_wakeup.cancel();
        let Some(deadline) = deadline else {
            return;
        };
        self.seen_wakeup.arm_until(
            deadline,
            tokio::time::Instant::from_std(deadline + Duration::from_millis(1)),
            self.runtime.as_ref(),
            &self.waker,
        );
    }

    fn mark_snapshot_dirty(&mut self, id: AccountId) {
        self.dirty_snapshots.entry(id).or_insert_with(Instant::now);
    }

    /// Queues a full sidebar snapshot for Accounts whose debounce window has elapsed.
    fn save_dirty_snapshots(&mut self) {
        let now = Instant::now();
        let due: Vec<AccountId> = self
            .dirty_snapshots
            .iter()
            .filter(|(_, since)| now.duration_since(**since) >= zstore::SNAPSHOT_DEBOUNCE)
            .map(|(id, _)| id.clone())
            .collect();
        for id in due {
            self.dirty_snapshots.remove(&id);
            self.queue_snapshot_for(&id);
        }
    }

    /// Queues all dirty sidebar snapshots immediately without waiting for `SNAPSHOT_DEBOUNCE`.
    fn flush_dirty_snapshots(&mut self) {
        let pending: Vec<AccountId> = std::mem::take(&mut self.dirty_snapshots)
            .into_keys()
            .collect();
        for id in pending {
            self.queue_snapshot_for(&id);
        }
    }

    fn queue_snapshot_for(&mut self, id: &AccountId) {
        let (Some(acct), Some(store)) = (self.app_state.account(id), self.vault.store(id)) else {
            return;
        };
        let snapshot = snapshot_of(acct);
        if let Err(err) = store.save_snapshot_async(snapshot) {
            tracing::warn!(account = %id, error = %err, "could not cache the sidebar");
        }
    }

    /// Applies `actions` in order. Returns whether there were any, and whether all of
    /// them were text edits (see [`is_text_edit`]).
    fn apply_ui_actions(&mut self, actions: Vec<UiAction>) -> (bool, bool) {
        let acted = !actions.is_empty();
        let text_only = actions.iter().all(is_text_edit);
        // Whether the Organization on screen was removed. Until the view is projected again, the
        // user still sees it, so what they do next is not meant for the one that took its place.
        let mut gone = false;
        for action in actions {
            match action {
                UiAction::RemoveAccount(id) => gone |= self.remove_account(id),
                UiAction::SelectAccount(id) if self.app_state.account(&id).is_some() => {
                    gone = false;
                    self.show_account(&id, |_| {});
                }
                // It names its Account, so it is meant for that one whatever else was removed.
                UiAction::OpenCrossOrgConversation {
                    account,
                    conversation,
                } if self.app_state.account(&account).is_some() => {
                    gone = false;
                    self.show_account(&account, |host| host.open_conversation(conversation));
                }
                _ if gone => {}
                UiAction::LoadOlderMessages {
                    conversation,
                    before_id,
                } => {
                    // A connected supervisor answers with a complete page, and the cache may have
                    // gaps, so cached rows wait until that page fails. While reconnecting the
                    // page can take long, and without a supervisor it fails at once.
                    if let Some(id) = self.app_state.active_account.clone()
                        && self.is_reconnecting(&id)
                    {
                        self.load_older_cached(&id, &conversation, before_id);
                    }
                    self.reduce_and_run(ModelInput::Ui(UiAction::LoadOlderMessages {
                        conversation,
                        before_id,
                    }));
                }
                UiAction::RetryFailedFetches => {
                    if let Some(id) = self.app_state.active_account.clone() {
                        self.retry_media(&id);
                    }
                    self.reduce_and_run(ModelInput::Ui(UiAction::RetryFailedFetches));
                }
                other => self.reduce_and_run(ModelInput::Ui(other)),
            }
        }
        (acted, text_only)
    }

    /// Makes `id` the active Account. Messages seen in another one are not marked read any more.
    fn select_account(&mut self, id: AccountId) {
        if self.app_state.active_account.as_ref() != Some(&id) {
            if let Some(prev) = self.app_state.active_account.clone()
                && let Some(store) = self.vault.store(&prev)
            {
                store.shrink_memory();
            }
            self.clear_pending_seen();
        }
        self.reduce_and_run(ModelInput::Ui(UiAction::SelectAccount(id)));
    }

    /// Forgets the Account `id`: its place in the account list, its cache, its images, and, in
    /// the background, its event queue and its API key. A step that fails is logged and the
    /// others still run. Until all of them have worked, the list keeps the ID in its pending
    /// removals, for [`Self::retry_removals`]. Its own window closes. Returns whether this window
    /// showed it.
    fn remove_account(&mut self, id: AccountId) -> bool {
        if !self.vault.contains(&id) && self.app_state.account(&id).is_none() {
            return false;
        }
        let was_active = self.app_state.active_account.as_ref() == Some(&id);
        self.close_window_of(&id);
        self.in_window(None, |host| host.remove_account_from_main(id));
        was_active
    }

    /// [`Self::remove_account`] with the main window's state, once the Account's own window is
    /// gone.
    fn remove_account_from_main(&mut self, id: AccountId) {
        let media = self.media.detach_account(&id);
        let emit = self.vault_emitter();
        let saved = self
            .vault
            .remove_account(&id, media, self.runtime.as_ref(), emit);

        let was_active = self.app_state.active_account.as_ref() == Some(&id);
        if was_active || self.pending_seen.as_ref().is_some_and(|p| p.0 == id) {
            self.clear_pending_seen();
        }
        self.dirty_snapshots.remove(&id);
        let removed_markers = self.settings.prefs.remove_account_channel_markers(&id);
        let removed_avatar = self.settings.prefs.remove_account_default_avatar(&id);
        if removed_markers || removed_avatar {
            self.apply_settings();
            if !self.offline_scene
                && let Some(data_dir) = self.vault.data_dir()
                && let Err(err) = self.settings.save(data_dir)
            {
                tracing::warn!(error = %err, "could not save settings after account removal");
            }
        }
        self.for_each_window(|host| host.view.forget_account(&id));
        // The projection that follows drops the decoded images and the open spoilers, as it does
        // whenever the active Account changes, and redraws the rows that showed them.
        self.reduce_and_run(ModelInput::Ui(UiAction::RemoveAccount(id.clone())));
        if self.app_state.accounts.is_empty() {
            // A sign-in under way keeps its form.
            if !self.view.login.submitting && !self.sso.is_pending() {
                self.reset_login_form();
            }
            self.view.open_login();
        }
        if !saved {
            let error = Some(LIST_NOT_SAVED.to_owned());
            let active = self.app_state.active_account.clone();
            match active.and_then(|id| self.app_state.account_mut(&id)) {
                Some(acct) => acct.write_error = error.map(WriteError::Other),
                None => self.view.login.error = error,
            }
        }
        tracing::info!(account = %id, "organization removed");
    }

    /// Whether the Account has a supervisor that is not connected right now.
    fn is_reconnecting(&self, id: &AccountId) -> bool {
        self.vault.has_supervisor(id)
            && self
                .app_state
                .account(id)
                .is_some_and(|a| a.connection != ConnectionState::Connected)
    }

    fn open_conversation(&mut self, conv: ConversationKey) {
        self.reduce_and_run(ModelInput::Ui(UiAction::OpenConversation(conv)));
    }

    /// Saves `conv` as the Conversation that Account `id` opens with at the next start.
    fn remember_open(&self, id: &AccountId, conv: &ConversationKey) {
        if let Some(store) = self.vault.store(id) {
            let saved = serde_json::to_string(conv)
                .map_err(|e| e.to_string())
                .and_then(|json| {
                    store
                        .set_sync_value(ACTIVE_CONVERSATION_KEY, &json)
                        .map_err(|e| e.to_string())
                });
            if let Err(err) = saved {
                tracing::warn!(account = %id, error = %err, "could not save the open conversation");
            }
        }
    }

    fn fail_login(&mut self, reason: String) {
        self.view.login.submitting = false;
        self.view.login.error = Some(reason);
    }

    fn handle_login(&mut self, sub: LoginSubmission) -> bool {
        // The email form replaces a browser sign-in, so a late callback finds nobody waiting.
        self.sso.on_email_login_started(&mut self.view.login);
        let realm_url = match validate_realm_url(&sub.realm_url) {
            Ok(url) => url,
            Err(reason) => {
                self.fail_login(reason);
                return true;
            }
        };
        let (username, api_key) = sub.into_credentials();
        self.spawn_login(realm_url, StoredCredentials { username, api_key });
        true
    }

    /// Signs in with `creds` in the background, for the email form and for browser sign-in.
    fn spawn_login(&mut self, realm_url: Url, creds: StoredCredentials) {
        let emit = self.vault_emitter();
        if let Err(reason) = self
            .vault
            .start_login(realm_url, creds, self.runtime.as_ref(), emit)
        {
            self.fail_login(reason);
        }
    }

    fn finish_login(&mut self, success: LoginSuccess) {
        let id = success.entry.account_id.clone();
        let existing_media = self.media.detach_account(&id);
        let CompletedLogin {
            account_id: id,
            realm_url,
            realm_icon_url,
            register,
            saved_input,
            media,
            client,
        } = match self.vault.complete_login(success, existing_media) {
            Ok(completed) => completed,
            Err(reason) => {
                self.fail_login(reason);
                return;
            }
        };
        self.media.attach_account(id.clone(), media, &realm_url);
        self.view.shared.sign_in_required.remove(&id);
        self.for_each_window(|host| {
            if host.window.is_none() || host.app_state.active_account.as_ref() == Some(&id) {
                host.view.clear_external_media_placeholders();
                host.clear_pending_seen();
            }
        });
        // Signing in again to an Organization with its own window leaves the main one as it is.
        let own = self.window_of(&id);
        if own.is_some() {
            self.request_focus(own.as_deref());
        }
        let dm_inbox_flags = saved_input.dm_inbox_flags;
        let fx = reduce(
            &mut self.app_state,
            ModelInput::AccountSignedIn(AccountSignedIn {
                account: id.clone(),
                realm_url,
                realm_icon_url,
                register: Box::new(register),
                select_account: own.is_none(),
                auto_mark_read: saved_input.auto_mark_read,
                drafts: saved_input.drafts,
                saved_outbox: saved_input.outbox,
            }),
        );
        if let Some(flags) = dm_inbox_flags {
            reduce(
                &mut self.app_state,
                ModelInput::DmInboxFlagsLoaded {
                    account: id.clone(),
                    flags,
                },
            );
        }
        self.save_realm_icon(&id);
        self.sso.on_login_finished();
        self.reset_login_form();
        self.spawn_supervisor(&id, client);
        self.run_effects(fx);
        tracing::info!(account = %id, "organization added");
    }

    /// Closes and empties the login form. Who handles `zulip://` lives in `shared` and stays.
    fn reset_login_form(&mut self) {
        self.view.login = LoginFormState::default();
    }

    /// Opens a clicked link. Returns whether that changed what Piluz shows.
    fn handle_open_url(&mut self, raw: &str) -> bool {
        let realm = self.app_state.active().map(|a| a.realm_url.clone());
        match resolve_external_url(raw, realm.as_deref()) {
            Some(url) => {
                if self.open_in_app(&url) {
                    return true;
                }
                self.open_in_browser(&url);
            }
            None => tracing::info!("refused to open a link with an unsupported scheme"),
        }
        false
    }

    /// Shows what a link into the active Organization names. Returns `false` for a link that has
    /// to go to the browser.
    fn open_in_app(&mut self, url: &Url) -> bool {
        let Some(acct) = self.app_state.active() else {
            return false;
        };
        let find = |operand: &str| {
            let channels = acct.channels.values().map(|c| (c.id, c.name.as_str()));
            zulip_link::find_channel(operand, channels)
        };
        let Some(link) = zulip_link::parse(url, &acct.realm_url, acct.user_id, find) else {
            return false;
        };
        let account = acct.id.clone();
        let (action, seek) = match link {
            ZulipLink::Channel(channel) => (UiAction::OpenView(ActiveView::Channel(channel)), None),
            ZulipLink::Conversation {
                conversation,
                near,
                with,
            } => match near.or(with) {
                Some(message_id) => (
                    UiAction::OpenMessage {
                        conversation,
                        message_id,
                        at_message: near.is_some(),
                    },
                    near.map(|message_id| Seek {
                        account,
                        message_id,
                    }),
                ),
                None => (UiAction::OpenConversation(conversation), None),
            },
        };
        // The saved place being opened again is the main window's.
        if self.window.is_none() {
            self.forget_restore();
        }
        self.seek = seek;
        self.view.leave_sidebar();
        self.reduce_and_run(ModelInput::Ui(action));
        self.load_cached_linked_message();
        true
    }

    /// Offline, shows a linked message from the cache if it is there, with those before it.
    fn load_cached_linked_message(&mut self) {
        let Some(acct) = self.app_state.active() else {
            return;
        };
        if acct.connection == ConnectionState::Connected || !acct.messages.is_empty() {
            return;
        }
        let Some(linked) = acct.linked.as_ref().filter(|l| l.at_message) else {
            return;
        };
        let (id, conv, message) = (
            acct.id.clone(),
            linked.conversation.clone(),
            linked.message_id,
        );
        let end = MessageId(message.0.saturating_add(1));
        let cached = self.vault.store(&id).is_some_and(|store| {
            store
                .load_messages_before(&conv, end, 1)
                .is_ok_and(|rows| rows.iter().any(|row| row.id == message))
        });
        if cached {
            self.load_cached_messages(&id, &conv, Some(end));
        }
    }

    /// Scrolls to the message a link named, and selects it, once the list has it. Run after the
    /// view was projected. Returns whether the view has to be drawn again.
    fn continue_seek(&mut self) -> bool {
        let Some(seek) = &self.seek else {
            return false;
        };
        let id = seek.message_id;
        let linked = self
            .app_state
            .active()
            .filter(|a| a.id == seek.account)
            .and_then(|a| {
                let linked = a.linked.as_ref().filter(|l| l.message_id == id)?;
                (a.active_conversation.as_ref() == Some(&linked.conversation)).then_some(linked)
            });
        let Some(linked) = linked else {
            // The user went elsewhere.
            self.seek = None;
            return false;
        };
        // The list still shows what was open before.
        if self.view.conversation.key.as_ref() != Some(&linked.conversation) {
            return false;
        }
        let messages = &self.view.conversation.messages;
        let holds = messages.iter().any(|m| m.id == id);
        if !holds {
            if !messages.is_empty() && !linked.locating {
                self.seek = None;
            }
            return false;
        }
        self.seek = None;
        self.view.select_message(id);
        self.view.reveal_message(id).is_some()
    }

    /// Decodes an image loaded for Account `id`. The image of an Account that no window shows is
    /// dropped: it is in the disk cache for when that Account opens.
    #[cfg(test)]
    fn decode_media(&mut self, id: &AccountId, url: String, bytes: Vec<u8>, cached_on_disk: bool) {
        self.decode_media_for_slot(id, url, zui::MediaSlot::BlockImage, bytes, cached_on_disk);
    }

    #[cfg(test)]
    fn decode_media_for_slot(
        &mut self,
        id: &AccountId,
        url: String,
        slot: zui::MediaSlot,
        bytes: Vec<u8>,
        cached_on_disk: bool,
    ) {
        let is_shown = self.is_shown(id);
        if let Some(dimensions) =
            self.media
                .decode_media_for_slot(id, url.clone(), slot, bytes, cached_on_disk, is_shown)
        {
            for view in self.views_of(id) {
                view.note_media_dimensions(&url, dimensions);
            }
        }
    }

    /// Requests every image the active window references that is not decoded yet.
    fn request_media(&mut self) {
        let Some(id) = self.app_state.active_account.clone() else {
            return;
        };
        let has_supervisor = self.vault.has_supervisor(&id);
        let acct_state = self.app_state.account(&id);
        let vault = &mut self.vault;
        let learned = self.media.request_window_media(
            &id,
            acct_state,
            &mut self.view,
            has_supervisor,
            |command| vault.send_command(&id, command),
        );
        for (url, dims) in learned {
            for view in self.views_of(&id) {
                view.note_media_dimensions(&url, dims);
            }
        }
    }

    /// Starts loading each Organization's logo that is new or was not loaded yet.
    fn request_org_icons(&mut self) -> bool {
        let icons: Vec<(AccountId, Option<String>)> = self
            .app_state
            .accounts
            .iter()
            .map(|a| (a.id.clone(), a.resolved_realm_icon_url()))
            .collect();
        let vault = &mut self.vault;
        self.media
            .request_org_icons(&icons, &mut self.view.shared.org_icons, |id, command| {
                vault.send_command(id, command)
            })
    }

    /// Saves the logo URL of Account `id` in the Account list if it changed, so the logo shows on
    /// the next start before the Account connects.
    fn save_realm_icon(&mut self, id: &AccountId) {
        let Some(url) = self.app_state.account(id).map(|a| a.realm_icon_url.clone()) else {
            return;
        };
        self.vault.save_realm_icon(id, url);
    }

    /// Has the views of Account `id` say that the image at `url` cannot be shown.
    fn image_unavailable(&mut self, id: &AccountId, url: &str) {
        for view in self.views_of(id) {
            view.set_media_placeholder(url.to_owned(), MediaPlaceholder::Unavailable);
        }
    }

    /// Moves decoded images into the views of their Account, dropping those that no window shows
    /// any more, and starts on the next large image. Returns whether a view changed.
    fn poll_pending_images(&mut self) -> bool {
        let shown = self.shown_accounts();
        let outcome = self.media.poll_pending_images(&shown);
        let mut changed = false;
        for (account, url) in outcome.failed {
            self.image_unavailable(&account, &url);
            changed = true;
        }
        let mut any_dropped = false;
        let mut sharper_wanted = false;
        for (account, slot, url, pixels, decoded_bytes) in outcome.decoded {
            let large = slot == zui::MediaSlot::Viewer;
            for view in self.views_of(&account) {
                let viewing = view.image_viewer().is_some_and(|v| v.full == url);
                // Only the window that shows the large image keeps it.
                if large && !viewing {
                    continue;
                }
                view.insert_media(url.clone(), pixels.clone(), decoded_bytes);
                if large {
                    view.media.mark_enlarged(&url);
                } else {
                    // Opened while the smaller one was decoding.
                    sharper_wanted |= viewing;
                }
                // Making room may have dropped a smaller image that is still on screen.
                any_dropped |= view.wants_dropped_media();
            }
            changed = true;
        }
        if sharper_wanted {
            self.media.mark_dirty();
        }
        if any_dropped {
            self.on_media_needed();
        } else if outcome.wake_ui {
            wake(&self.waker);
        }
        changed
    }

    /// Stops every supervisor (each deletes its event queue) and finishes removing Accounts, all
    /// within a bounded time, then stops the runtime. The host cannot start again. Also run on
    /// drop. A second call does nothing.
    pub fn shutdown(&mut self) {
        // A runtime started after the first call still has to stop.
        if std::mem::replace(&mut self.shut_down, true) && self.runtime.is_none() {
            return;
        }
        self.in_window(None, Self::remember_place);
        self.updates.on_shutdown();
        self.update_wakeup.cancel();
        self.model_wakeup.cancel();
        self.presence_wakeup.cancel();
        self.clear_all_pending_seen();
        self.sso.on_shutdown();
        self.flush_dirty_snapshots();
        // A clean exit commits debounced Drafts and sidebar changes now rather than leaving them
        // to the writer thread's timer, and makes up for outbox writes that failed.
        self.vault.flush_all(&self.app_state);
        let supervisors = self.vault.take_supervisors();
        self.signals_tx = None;
        self.media.shutdown();
        let Some(runtime) = self.runtime.take() else {
            return;
        };
        let events_rx = &mut self.events_rx;
        let login_submitting = self.view.login.submitting;
        self.vault.shutdown_runtime(
            runtime,
            supervisors,
            move || {
                // A sign-in nobody will finish must not hold up the deletion of an API key. Its
                // result holds the lock for that, also when it is sent only after this loop.
                events_rx.close();
                let mut removed = Vec::new();
                while let Ok(event) = events_rx.try_recv() {
                    if let HostEvent::Vault(VaultEvent::RemovalFinished {
                        account,
                        completed: true,
                    }) = event
                    {
                        removed.push(account);
                    }
                }
                removed
            },
            login_submitting,
        );
    }
}

impl Drop for AppHost {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use zapi::{Credentials, SecretString, ZulipClient};
    use zmodel::{OutboxEntry, SendFailure, TopicSummary, TypingEntry};
    use zstore::{AccountIndex, account_db_path};

    use super::*;
    use crate::accounts::{ACTIVITY_REPORT_INTERVAL, AccountRes, AccountStores, ID_TAKEN};

    fn typing_host() -> (AppHost, Arc<AtomicUsize>) {
        let mut host = AppHost::empty(None, Arc::new(MemorySecretStore::new()));
        host.app_state.accounts.push(AccountState::new(
            AccountId("acct-typing".to_owned()),
            "https://chat.zune.test/",
        ));
        let wakes = Arc::new(AtomicUsize::new(0));
        let counter = wakes.clone();
        host.start_runtime(Some(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        })));
        (host, wakes)
    }

    fn set_typing(host: &mut AppHost, expires_at_ms: u64) {
        let conv = ConversationKey::channel_topic(ChannelId(1), "typing");
        host.app_state.accounts[0].typing.insert(
            conv,
            vec![TypingEntry {
                user_id: UserId(2),
                expires_at_ms,
            }],
        );
    }

    #[test]
    fn typing_expiry_wakes_once_and_idle_never_wakes() {
        let (mut host, wakes) = typing_host();
        assert!(!host.poll_once(), "an idle poll is not a change");
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(wakes.load(Ordering::SeqCst), 0, "woke with nobody typing");

        let deadline = elapsed_ms(host.started_at) + 150;
        set_typing(&mut host, deadline);
        for _ in 0..5 {
            assert!(!host.poll_once(), "typing expired early");
        }
        assert_eq!(
            host.model_wakeup.scheduled.as_ref().map(|w| w.0),
            Some(deadline)
        );
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(wakes.load(Ordering::SeqCst), 1, "one timer per deadline");
        assert!(host.poll_once(), "expiry is a change");
        assert!(host.app_state.accounts[0].typing.is_empty());
        assert!(host.model_wakeup.scheduled.is_none());

        assert!(!host.poll_once());
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(wakes.load(Ordering::SeqCst), 1, "woke after typing ended");
    }

    #[test]
    fn a_new_local_day_redraws_the_message_rows_once() {
        let mut host = AppHost::empty(None, Arc::new(MemorySecretStore::new()));
        let version = host.view.messages_version;
        assert!(!host.poll_once(), "the first poll only records the day");
        assert_eq!(host.view.messages_version, version);

        host.last_local_day = Some((1999, 12, 31));
        assert!(host.poll_once(), "a new day is a change");
        assert_ne!(host.view.messages_version, version);
        let version = host.view.messages_version;
        assert!(!host.poll_once());
        assert_eq!(host.view.messages_version, version);
    }

    #[test]
    fn stopped_or_dropped_typers_cancel_their_wakeup() {
        let (mut host, wakes) = typing_host();
        let conv = ConversationKey::channel_topic(ChannelId(1), "typing");
        let soon = elapsed_ms(host.started_at) + 150;
        let later = soon + 60_000;
        let entry = |user: u64, expires_at_ms: u64| TypingEntry {
            user_id: UserId(user),
            expires_at_ms,
        };
        host.app_state.accounts[0]
            .typing
            .insert(conv.clone(), vec![entry(2, soon), entry(3, later)]);
        host.poll_once();
        assert_eq!(
            host.model_wakeup.scheduled.as_ref().map(|w| w.0),
            Some(soon)
        );

        // The earlier typer goes away: its timer is replaced by one for the later typer.
        host.app_state.accounts[0]
            .typing
            .insert(conv.clone(), vec![entry(3, later)]);
        host.poll_once();
        assert_eq!(
            host.model_wakeup.scheduled.as_ref().map(|w| w.0),
            Some(later)
        );

        // Typing stops: no timer is left.
        host.app_state.accounts[0].typing.clear();
        host.poll_once();
        assert!(host.model_wakeup.scheduled.is_none());
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(wakes.load(Ordering::SeqCst), 0, "a cancelled timer fired");

        // Shutdown aborts a pending timer too.
        let deadline = elapsed_ms(host.started_at) + 150;
        set_typing(&mut host, deadline);
        host.poll_once();
        assert!(host.model_wakeup.scheduled.is_some());
        host.shutdown();
        assert!(host.model_wakeup.scheduled.is_none());
    }

    #[test]
    fn extreme_typing_expiry_leaves_a_live_timer() {
        let (mut host, wakes) = typing_host();
        set_typing(&mut host, u64::MAX - 1);
        host.poll_once();
        let pending = host.model_wakeup.scheduled.as_ref().map(|w| w.0);
        assert_eq!(pending, Some(u64::MAX - 1), "extreme expiry scheduled");
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(wakes.load(Ordering::SeqCst), 0);
        // A timer task that panicked on its deadline would already be finished.
        assert!(
            host.model_wakeup
                .scheduled
                .as_ref()
                .is_some_and(|w| !w.1.is_finished()),
            "timer task ended early"
        );
    }

    fn typing_ops(host: &AppHost) -> Vec<zapi::TypingOp> {
        host.vault
            .dropped_commands
            .iter()
            .filter_map(|c| match c {
                SyncCommand::Request(AccountRequest::SetTyping { request }) => Some(request.op),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn idle_outgoing_typing_wakes_and_sends_stop() {
        let (mut host, wakes) = typing_host();
        let id = host.app_state.accounts[0].id.clone();
        host.app_state.active_account = Some(id);
        let acct = &mut host.app_state.accounts[0];
        acct.connection = ConnectionState::Connected;
        acct.typing_stopped_wait_ms = 150;
        let conv = ConversationKey::channel_topic(ChannelId(1), "typing");
        host.view.push_action(UiAction::EditDraft {
            key: DraftKey::Conversation(conv),
            text: zmodel::DraftText("h".to_owned()),
        });
        host.poll_once();
        assert_eq!(typing_ops(&host), vec![zapi::TypingOp::Start]);
        let Some(edited) = host.app_state.accounts[0]
            .outgoing_typing
            .as_ref()
            .map(|o| o.last_edited_ms)
        else {
            panic!("typing did not start");
        };
        assert_eq!(
            host.model_wakeup.scheduled.as_ref().map(|w| w.0),
            Some(edited + 150),
            "idle deadline armed"
        );

        // Idle polls before the deadline send nothing more.
        assert!(!host.poll_once());
        assert_eq!(typing_ops(&host).len(), 1);
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(
            wakes.load(Ordering::SeqCst),
            1,
            "one wakeup for the idle deadline"
        );
        host.poll_once();
        assert_eq!(
            typing_ops(&host),
            vec![zapi::TypingOp::Start, zapi::TypingOp::Stop]
        );
        assert!(host.app_state.accounts[0].outgoing_typing.is_none());
        assert!(
            host.model_wakeup.scheduled.is_none(),
            "cancelled once typing stopped"
        );
    }

    #[test]
    fn tick_now_past_the_idle_deadline_cancels_the_wakeup() {
        let (mut host, _) = typing_host();
        let id = host.app_state.accounts[0].id.clone();
        host.app_state.active_account = Some(id);
        host.app_state.accounts[0].connection = ConnectionState::Connected;
        host.view.push_action(UiAction::EditDraft {
            key: DraftKey::Conversation(ConversationKey::channel_topic(ChannelId(1), "t")),
            text: zmodel::DraftText("h".to_owned()),
        });
        host.poll_once();
        let Some(deadline) = host.model_wakeup.scheduled.as_ref().map(|w| w.0) else {
            panic!("no wakeup armed");
        };
        // Only the outgoing typing state changes, which `tick_now` does not report.
        assert!(!host.tick_now(deadline));
        assert!(host.app_state.accounts[0].outgoing_typing.is_none());
        assert!(
            host.model_wakeup.scheduled.is_none(),
            "stale wakeup left armed"
        );
        assert_eq!(
            typing_ops(&host),
            vec![zapi::TypingOp::Start, zapi::TypingOp::Stop]
        );
    }

    #[test]
    fn a_file_read_finished_after_going_offline_fails_the_upload() {
        let (mut host, _) = typing_host();
        let id = host.app_state.accounts[0].id.clone();
        host.app_state.active_account = Some(id.clone());
        host.app_state.accounts[0].connection = ConnectionState::Backoff {
            attempt: 1,
            retry_in_ms: 500,
        };
        let sent = host.events_tx.send(HostEvent::FileRead {
            account: id,
            key: DraftKey::Conversation(ConversationKey::channel_topic(ChannelId(1), "t")),
            filename: "a.png".to_owned(),
            result: Ok(vec![1, 2, 3]),
        });
        assert!(sent.is_ok());
        host.poll_once();
        assert_eq!(
            host.app_state.accounts[0].upload_state,
            zmodel::UploadState::Failed {
                reason: OFFLINE_UPLOAD.to_owned()
            }
        );
        assert!(
            !host
                .vault
                .dropped_commands
                .iter()
                .any(|c| matches!(c, SyncCommand::UploadFile { .. })),
            "upload forwarded while offline"
        );
    }

    #[test]
    fn writes_without_a_supervisor_fail_at_once_and_messages_wait() {
        let (mut host, _) = typing_host();
        let id = host.app_state.accounts[0].id.clone();
        host.app_state.active_account = Some(id.clone());
        host.app_state.accounts[0].connection = ConnectionState::Connected;
        let key = DraftKey::Conversation(ConversationKey::channel_topic(ChannelId(1), "t"));
        for action in [
            UiAction::EditDraft {
                key: key.clone(),
                text: zmodel::DraftText("body".to_owned()),
            },
            UiAction::SendDraft(key.clone()),
            UiAction::BeginEditMessage(MessageId(4)),
        ] {
            host.view.push_action(action);
        }
        host.poll_once();
        let acct = &host.app_state.accounts[0];
        assert_eq!(acct.send_state, zmodel::SendState::Idle);
        assert!(acct.drafts.is_empty());
        assert_eq!(acct.outbox.len(), 1);
        assert_eq!(acct.outbox[0].state, OutboxState::Queued);
        let retry_at = acct.outbox[0].retry_at_ms;
        assert!(retry_at.is_some());
        assert_eq!(
            host.model_wakeup.scheduled.as_ref().map(|w| w.0),
            retry_at,
            "the next attempt wakes the UI thread"
        );
        assert!(
            acct.editing
                .as_ref()
                .is_some_and(|e| !e.loading && e.error.is_some())
        );
    }

    #[test]
    fn attachments_offline_fail_without_naming_the_file() {
        let (mut host, _) = typing_host();
        let id = host.app_state.accounts[0].id.clone();
        host.app_state.active_account = Some(id.clone());
        let key = DraftKey::Conversation(ConversationKey::channel_topic(ChannelId(1), "t"));
        host.view.push_intent(HostIntent::Upload(PendingUpload {
            account: id,
            key,
            path: PathBuf::from("/home/someone/private/plans.pdf"),
        }));
        assert!(host.poll_once());
        match &host.app_state.accounts[0].upload_state {
            zmodel::UploadState::Failed { reason } => {
                assert_eq!(reason, OFFLINE_UPLOAD);
            }
            other => panic!("upload not refused: {other:?}"),
        }
    }

    #[test]
    fn attachments_never_reach_an_account_they_were_not_attached_in() {
        let (mut host, _) = typing_host();
        let first = host.app_state.accounts[0].id.clone();
        let second = AccountId("acct-second".to_owned());
        host.app_state.accounts.push(AccountState::new(
            second.clone(),
            "https://second.zune.test/",
        ));
        host.app_state.active_account = Some(second);
        let upload = |account: AccountId| PendingUpload {
            account,
            key: DraftKey::Conversation(ConversationKey::channel_topic(ChannelId(1), "t")),
            path: PathBuf::from("/home/someone/private/plans.pdf"),
        };
        let states = |host: &AppHost| -> Vec<bool> {
            host.app_state
                .accounts
                .iter()
                .map(|a| a.upload_state == zmodel::UploadState::Idle)
                .collect()
        };
        // Its Account is gone, so nothing is uploaded, and nobody sees an error about it.
        host.view.push_intent(HostIntent::Upload(upload(AccountId(
            "acct-removed".to_owned(),
        ))));
        host.poll_once();
        assert!(!host.view.has_pending_uploads());
        assert_eq!(states(&host), [true, true]);

        // Offline, the failure shows in the Account it was attached in, which is not active.
        host.view.push_intent(HostIntent::Upload(upload(first)));
        host.poll_once();
        assert_eq!(states(&host), [false, true]);
    }

    #[test]
    fn upload_reads_are_bounded_and_name_no_path() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("secret-plans.txt");
        let path_text = path.to_string_lossy().into_owned();
        let dir_text = dir.path().to_string_lossy().into_owned();
        let leaks = |e: &str| e.contains("secret-plans") || e.contains(&dir_text);
        let refused = |p: &Path| match read_upload(p, 10, 1) {
            Ok(_) => panic!("read accepted"),
            Err(e) => e,
        };

        std::fs::write(&path, b"")?;
        assert_eq!(refused(&path), "Selected file is empty.");

        std::fs::write(&path, b"0123456789A")?;
        let err = refused(&path);
        assert_eq!(err, "File exceeds the 1 MiB server limit.");
        assert!(!leaks(&err) && !err.contains(&path_text));

        std::fs::write(&path, b"0123456789")?;
        assert_eq!(read_upload(&path, 10, 1).as_deref(), Ok(&b"0123456789"[..]));

        let err = refused(dir.path());
        assert_eq!(err, "Only regular files can be uploaded.");
        assert!(!leaks(&err));
        assert_eq!(
            refused(&dir.path().join("missing")),
            "Could not read the selected file."
        );

        assert_eq!(upload_filename(&path), "secret-plans.txt");
        assert_eq!(upload_filename(Path::new("/")), FALLBACK_UPLOAD_NAME);

        // A FIFO is refused without opening it, which would block until a writer appears.
        #[cfg(unix)]
        {
            let fifo = dir.path().join("pipe");
            let made = std::process::Command::new("mkfifo").arg(&fifo).status();
            if made.is_ok_and(|s| s.success()) {
                assert_eq!(refused(&fifo), "Only regular files can be uploaded.");
            }
        }
        Ok(())
    }

    #[test]
    fn tick_now_never_moves_the_clock_back() {
        let (mut host, _) = typing_host();
        set_typing(&mut host, 10_000);
        assert!(!host.tick_now(9_999));
        assert!(host.tick_now(10_001));
        assert!(!host.tick_now(5));
        assert_eq!(host.app_state.now_ms, 10_001);
    }

    fn channel(id: u64, name: &str) -> zmodel::ChannelSummary {
        zmodel::ChannelSummary {
            id: ChannelId(id),
            name: name.to_owned(),
            subscribed: true,
            muted: false,
            pinned: false,
            color: None,
            description: String::new(),
            invite_only: false,
        }
    }

    fn notify_host() -> (AppHost, MemoryNotifier, AccountId) {
        let notifier = MemoryNotifier::new();
        let mut host = AppHost::empty(None, Arc::new(MemorySecretStore::new()))
            .with_notifier(Arc::new(notifier.clone()));
        let id = AccountId("acct-notify".to_owned());
        let mut acct = AccountState::new(id.clone(), "https://chat.zune.test/");
        acct.realm_name = "Zune".to_owned();
        acct.channels.insert(ChannelId(5), channel(5, "general"));
        host.app_state.accounts.push(acct);
        host.app_state.active_account = Some(id.clone());
        (host, notifier, id)
    }

    fn dto(id: u64, sender: &str) -> MessageDto {
        let value = serde_json::json!({
            "id": id,
            "sender_id": 11,
            "sender_full_name": sender,
            "sender_email": "friend@zune.test",
            "type": "stream",
            "stream_id": 5,
            "subject": "",
            "display_recipient": "general",
            "content": "<p>secret body</p>",
            "timestamp": 1,
            "flags": [],
        });
        match serde_json::from_value(value) {
            Ok(dto) => dto,
            Err(err) => panic!("message dto: {err}"),
        }
    }

    const LINK: &str = "https://chat.zune.test/#narrow/channel/5-general/topic/plans/near/3";

    fn topic_dto(id: u64, topic: &str) -> MessageDto {
        let mut message = dto(id, "A");
        message.subject = topic.to_owned();
        message
    }

    fn linked_page(topic: &str, ids: [u64; 2]) -> AccountResponse {
        AccountResponse::HistoryLoaded {
            conversation: ConversationKey::channel_topic(ChannelId(5), topic),
            messages: ids.map(|id| topic_dto(id, topic)).into(),
            before_id: Some(MessageId(4)),
            found_oldest: true,
            found_newest: false,
        }
    }

    fn respond(host: &mut AppHost, account: &AccountId, response: AccountResponse) {
        host.reduce_and_run(ModelInput::Response {
            account: account.clone(),
            response,
        });
        host.view.sync_from_app_state(&host.app_state);
    }

    fn click(host: &mut AppHost, link: &str) {
        host.view.push_intent(HostIntent::OpenUrl(link.to_owned()));
    }

    #[test]
    fn a_link_to_a_message_opens_it_here() {
        let (mut host, _, id) = notify_host();
        host.reduce_and_run(ModelInput::Ui(UiAction::OpenConversation(
            ConversationKey::channel_topic(ChannelId(5), "elsewhere"),
        )));
        respond(
            &mut host,
            &id,
            AccountResponse::HistoryLoaded {
                conversation: ConversationKey::channel_topic(ChannelId(5), "elsewhere"),
                messages: vec![topic_dto(1, "elsewhere")],
                before_id: None,
                found_oldest: true,
                found_newest: true,
            },
        );
        click(&mut host, LINK);
        assert!(host.poll_once(), "the view is drawn again at once");
        assert!(host.view.conversation.messages.is_empty());
        assert!(host.seek.is_some(), "the page is still to come");

        respond(&mut host, &id, linked_page("plans", [2, 3]));
        host.poll_once();
        assert_eq!(host.view.selected_message(), Some(MessageId(3)));
        assert_eq!(
            host.view.take_frame_commands().reveal_row.as_deref(),
            Some("m3")
        );
        assert!(host.seek.is_none());

        let acct = &host.app_state.accounts[0];
        assert!(acct.detached_from_live);
        assert!(!acct.messages.is_awaiting_resync());
        assert!(acct.messages.found_oldest());
    }

    #[test]
    fn jumping_to_the_latest_drops_the_link() {
        let (mut host, _, _) = notify_host();
        click(&mut host, LINK);
        host.poll_once();
        host.view.push_action(UiAction::JumpToLatest);
        host.poll_once();
        assert!(host.app_state.accounts[0].linked.is_none());
        assert!(host.seek.is_none());
    }

    #[test]
    fn a_topic_linked_in_another_case_opens_under_its_name() {
        let (mut host, _, id) = notify_host();
        click(&mut host, &LINK.replace("plans", "Plans"));
        host.poll_once();
        let mut page = linked_page("Plans", [2, 3]);
        if let AccountResponse::HistoryLoaded { messages, .. } = &mut page {
            for message in messages {
                message.subject = "plans".to_owned();
            }
        }
        respond(&mut host, &id, page);
        host.poll_once();
        assert_eq!(
            host.app_state.accounts[0].active_conversation,
            Some(ConversationKey::channel_topic(ChannelId(5), "plans"))
        );
        assert_eq!(host.view.selected_message(), Some(MessageId(3)));
    }

    #[test]
    fn notifications_name_the_sender_and_never_the_body() {
        let (mut host, notifier, id) = notify_host();
        let general = ConversationKey::channel_topic(ChannelId(5), "");
        host.run_effects(vec![
            Effect::Notify {
                account: id.clone(),
                conversation: general.clone(),
                message_id: MessageId(9),
            },
            Effect::PersistMessages {
                account: id.clone(),
                messages: vec![dto(9, "Mock Friend")],
                views: Vec::new(),
            },
        ]);
        let dm = ConversationKey::direct_message([UserId(10), UserId(11)]);
        host.run_effects(vec![Effect::Notify {
            account: id.clone(),
            conversation: dm.clone(),
            message_id: MessageId(10),
        }]);
        let sent = notifier.sent();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].title, "#general › general chat");
        assert_eq!(sent[0].body, "New message from Mock Friend");
        let link = format!("piluz://conversation/{}/channel/5/topic/", id.0);
        assert_eq!(sent[0].deep_link.as_deref(), Some(link.as_str()));
        assert_eq!(sent[0].tag, sent[0].deep_link);
        assert_eq!(sent[1].title, "Direct message");
        assert_eq!(sent[1].body, "New direct message");
        for req in &sent {
            assert!(!req.body.contains("secret") && !req.title.contains("secret"));
        }

        // Looking at the Conversation suppresses it; a second Organization prefixes titles.
        host.app_state.accounts[0].set_active_view(Some(ActiveView::for_conversation(dm.clone())));
        host.set_window_focused(true);
        let notify_dm = Effect::Notify {
            account: id.clone(),
            conversation: dm,
            message_id: MessageId(11),
        };
        host.run_effects(vec![notify_dm.clone()]);
        assert_eq!(notifier.len(), 2, "focused open Conversation notified");
        host.set_window_focused(false);
        host.app_state.accounts.push(AccountState::new(
            AccountId("acct-other".to_owned()),
            "https://other.zune.test/",
        ));
        host.run_effects(vec![notify_dm]);
        assert_eq!(
            notifier.sent().last().map(|r| r.title.clone()),
            Some("Zune: Direct message".to_owned())
        );
    }

    /// The reply handler sends an event, and `poll_once` sends the message.
    #[test]
    fn a_replied_notification_is_sent_by_its_account() -> Result<(), Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        let notifier = MemoryNotifier::new();
        m.host.notifier = Arc::new(notifier.clone());
        let (a, b) = (m.a.clone(), m.b.clone());
        m.connect(&b)?;
        let mut reply = |text: &str, id: &AccountId| {
            let event = HostEvent::NotificationReplied(NotificationReply {
                deep_link: format!("piluz://conversation/{}/dm/10,11", id.0),
                text: text.to_owned(),
            });
            m.host.vault.sent_commands.clear();
            send_event(&m.host.events_tx, &m.host.waker, event);
            m.host.poll_once();
            assert_eq!(m.host.app_state.active_account.as_ref(), Some(&a));
            let sent = m.host.vault.sent_commands.iter();
            sent.filter_map(|c| match c {
                SyncCommand::Request(AccountRequest::SendReply { request, .. }) => {
                    Some(request.content.clone())
                }
                _ => None,
            })
            .collect::<Vec<_>>()
        };
        assert_eq!(reply(" on my way ", &b), ["on my way"]);
        assert!(notifier.is_empty());
        assert!(reply("  ", &b).is_empty());
        assert!(notifier.is_empty());
        // Account A has no connection.
        assert!(reply("on my way", &a).is_empty());
        let shown = notifier.sent().pop().map(|r| (r.title, r.body));
        let failed = (
            "Direct message".to_owned(),
            "Your reply could not be sent.".to_owned(),
        );
        assert_eq!(shown, Some(failed));
        Ok(())
    }

    #[test]
    fn an_incoming_draft_goes_below_typed_text_and_is_announced()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        let notifier = MemoryNotifier::new();
        m.host.notifier = Arc::new(notifier.clone());
        let data_dir = m
            .host
            .vault
            .data_dir()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let key = DraftKey::Conversation(ConversationKey::channel_topic(ChannelId(5), "images"));
        let leave = |account: &AccountId, text: &str| {
            zstore::leave_incoming_draft(
                &data_dir,
                &IncomingDraft {
                    account: account.clone(),
                    conversation: ConversationKey::channel_topic(ChannelId(5), "images"),
                    text: zmodel::DraftText(text.to_owned()),
                    send_before_unix_ms: None,
                },
            )
        };
        m.host.reduce_and_run(ModelInput::DraftLoaded(DraftLoaded {
            account: m.b.clone(),
            key: key.clone(),
            text: zmodel::DraftText("typed".to_owned()),
        }));
        let (a, b) = (m.a.clone(), m.b.clone());
        m.host.set_window_focused(true);
        leave(&a, "for a")?;
        leave(&b, "for b")?;
        leave(&AccountId("acct-unknown".to_owned()), "nobody")?;
        assert!(m.host.handle_event(HostEvent::DraftsWaiting));

        for (id, text) in [(&a, "for a"), (&b, "typed\n\nfor b")] {
            let expected = zmodel::DraftText(text.to_owned());
            let shown = m
                .host
                .app_state
                .account(id)
                .and_then(|a| a.drafts.get(&key));
            assert_eq!(shown, Some(&expected));
            assert_eq!(m.res(id).store.load_drafts()?, [(key.clone(), expected)]);
        }
        let sent = notifier.sent();
        let link = "piluz://conversation/acct-b/channel/5/topic/images";
        assert_eq!(sent.len(), 1, "the Conversation of acct-a is on screen");
        assert_eq!(sent[0].deep_link.as_deref(), Some(link));
        assert!(!sent[0].body.contains("for b"));

        let left = zstore::incoming_draft_files(&data_dir)?;
        assert_eq!(
            left.len(),
            1,
            "a Draft for an Account that is not open stays"
        );
        assert!(!m.host.handle_event(HostEvent::DraftsWaiting));
        std::fs::write(&left[0], "not json")?;
        assert!(!m.host.handle_event(HostEvent::DraftsWaiting));
        assert!(zstore::incoming_draft_files(&data_dir)?.is_empty());
        assert!(left[0].with_extension("rejected").exists());
        Ok(())
    }

    #[test]
    fn a_running_host_notices_a_draft_that_another_process_leaves()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        let data_dir = m
            .host
            .vault
            .data_dir()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let conversation = ConversationKey::direct_message([UserId(10), UserId(11)]);
        zstore::leave_incoming_draft(
            &data_dir,
            &IncomingDraft {
                account: m.a.clone(),
                conversation: conversation.clone(),
                text: zmodel::DraftText("hello".to_owned()),
                send_before_unix_ms: None,
            },
        )?;
        let deadline = Instant::now() + INCOMING_DRAFTS_CHECK_INTERVAL * 10;
        let key = DraftKey::Conversation(conversation);
        while !m.host.app_state.accounts[0].drafts.contains_key(&key) {
            assert!(Instant::now() < deadline, "the Draft was not picked up");
            m.host.poll_once();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(zstore::incoming_draft_files(&data_dir)?.is_empty());
        Ok(())
    }

    #[test]
    fn a_running_host_tracks_connected_mcp_clients_and_removes_them_on_exit()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        let data_dir = m
            .host
            .vault
            .data_dir()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        assert!(m.host.view.shared.mcp_clients.is_empty());
        let mut guard = zstore::McpPresenceGuard::enter(&data_dir, current_epoch_ms())?;
        guard.set_client_info(
            Some("claude-code"),
            Some("Claude Code"),
            Some("2.0.0"),
            Some("2025-11-25"),
        )?;
        guard.set_last_tool("save_draft", current_epoch_ms())?;

        let deadline = Instant::now() + Duration::from_secs(30);
        while m.host.view.shared.mcp_clients.is_empty() {
            assert!(Instant::now() < deadline, "MCP client was not noticed");
            m.host.poll_once();
            std::thread::sleep(Duration::from_millis(20));
        }
        let client = &m.host.view.shared.mcp_clients[0];
        assert_eq!(client.name.as_deref(), Some("Claude Code"));
        assert_eq!(client.version.as_deref(), Some("2.0.0"));
        assert_eq!(client.last_tool.as_deref(), Some("save_draft"));

        drop(guard);
        let deadline = Instant::now() + Duration::from_secs(30);
        while !m.host.view.shared.mcp_clients.is_empty() {
            assert!(Instant::now() < deadline, "MCP client removal not noticed");
            m.host.poll_once();
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn resolves_appimage_binary_path_only_inside_its_appdir() {
        use std::ffi::OsStr;
        assert_eq!(
            resolve_piluz_binary_path(
                Some(Path::new("/tmp/.mount_Piluz123/usr/bin/piluz")),
                Some(OsStr::new("/tmp/.mount_Piluz123")),
                Some(OsStr::new("/home/alice/Applications/Piluz.AppImage")),
            ),
            "/home/alice/Applications/Piluz.AppImage"
        );
        // Inherited $APPIMAGE from a parent process is ignored for a separate binary.
        assert_eq!(
            resolve_piluz_binary_path(
                Some(Path::new("/usr/local/bin/piluz")),
                Some(OsStr::new("/tmp/.mount_Other123")),
                Some(OsStr::new("/home/alice/Applications/Other.AppImage")),
            ),
            "/usr/local/bin/piluz"
        );
    }

    #[test]
    fn avoids_persisting_translocated_macos_path() {
        assert_eq!(
            exe_path_string(
                Some(Path::new(
                    "/private/var/folders/xx/abc/T/AppTranslocation/1234/d/Piluz.app/Contents/MacOS/piluz"
                )),
                true,
            ),
            "/Applications/Piluz.app/Contents/MacOS/piluz"
        );
    }

    #[test]
    fn a_message_whose_time_to_send_is_over_becomes_a_draft()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        let data_dir = m
            .host
            .vault
            .data_dir()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let conversation = ConversationKey::direct_message([UserId(10), UserId(11)]);
        let an_hour = 3_600_000;
        for (text, limit) in [("late", -1), ("in time", an_hour)] {
            zstore::leave_incoming_draft(
                &data_dir,
                &IncomingDraft {
                    account: m.a.clone(),
                    conversation: conversation.clone(),
                    text: zmodel::DraftText(text.to_owned()),
                    send_before_unix_ms: Some(current_epoch_ms() + limit),
                },
            )?;
        }
        assert!(m.host.handle_event(HostEvent::DraftsWaiting));
        assert!(zstore::incoming_draft_files(&data_dir)?.is_empty());
        let acct = &m.host.app_state.accounts[0];
        let queued: Vec<_> = acct.outbox.iter().map(|e| e.body.as_str()).collect();
        assert_eq!(queued, ["in time"]);
        let draft = acct.drafts.get(&DraftKey::Conversation(conversation));
        assert_eq!(draft.map(|d| d.0.as_str()), Some("late"));
        Ok(())
    }

    #[test]
    fn notification_replies_are_labelled_in_the_language_of_the_app() {
        let (mut host, notifier, id) = notify_host();
        host.view.set_locale("es");
        host.run_effects(vec![Effect::Notify {
            account: id,
            conversation: ConversationKey::channel_topic(ChannelId(5), ""),
            message_id: MessageId(9),
        }]);
        let label = notifier.sent().pop().and_then(|r| r.reply_label);
        assert_eq!(label.as_deref(), Some("Responder"));
    }

    #[test]
    fn muted_notifications_leave_the_tray_badge() {
        let (host, notifier, id) = notify_host();
        let tray = MemoryTrayController::new();
        let mut host = host.with_tray(Box::new(tray.clone()));
        let arrival = |count| {
            vec![
                Effect::Notify {
                    account: id.clone(),
                    conversation: ConversationKey::channel_topic(ChannelId(5), ""),
                    message_id: MessageId(9),
                },
                Effect::SetTrayBadge { count },
            ]
        };
        let mute = |host: &mut AppHost, muted| {
            let change = zui::SettingsChange::NotificationsMuted(muted);
            host.view.push_intent(zui::HostIntent::Settings(change));
            assert!(host.poll_once(), "drawn again");
        };
        mute(&mut host, true);
        host.run_effects(arrival(1));
        assert_eq!((notifier.len(), tray.changes()), (0, vec![1]));
        mute(&mut host, false);
        host.run_effects(arrival(2));
        assert_eq!((notifier.len(), tray.changes()), (1, vec![1, 2]));
    }

    /// Only the `subscription` event says that a Channel was joined. An error ends the wait, as no
    /// event follows it.
    #[test]
    fn a_join_waits_for_the_event_or_an_error() {
        let (mut host, _, id) = notify_host();
        host.app_state.accounts[0].connection = ConnectionState::Connected;
        host.view.sync_from_app_state(&host.app_state);
        // The dialog is closed, which does not end the wait.
        host.view.pending_join = [ChannelId(5), ChannelId(6)].into();
        let pending =
            |host: &AppHost| -> Vec<u64> { host.view.pending_join.iter().map(|id| id.0).collect() };
        let finished = |channel, result| {
            SyncSignal::Response(AccountResponse::ChannelSubscriptionFinished {
                channel_id: ChannelId(channel),
                subscribed: true,
                result,
            })
        };
        if let Some(general) = host.app_state.accounts[0].channels.get_mut(&ChannelId(5)) {
            general.subscribed = false;
        }
        host.on_signal(id.clone(), finished(5, Ok(())));
        host.on_signal(id.clone(), finished(6, Ok(())));
        host.view.sync_from_app_state(&host.app_state);
        assert_eq!(pending(&host), [5, 6], "HTTP 200 alone joins nothing");

        let other = AccountId("acct-other".to_owned());
        host.on_signal(other, finished(6, Err("no".to_owned())));
        assert_eq!(pending(&host), [5, 6], "another Organization's Channel 6");
        host.on_signal(id.clone(), finished(6, Err("no".to_owned())));
        assert_eq!(pending(&host), [5]);

        if let Some(general) = host.app_state.accounts[0].channels.get_mut(&ChannelId(5)) {
            general.subscribed = true;
        }
        host.view.sync_from_app_state(&host.app_state);
        assert!(pending(&host).is_empty());

        // Without a connection to send it over, there is nothing to wait for.
        host.view.pending_join.insert(ChannelId(6));
        host.run_effects(vec![Effect::Request {
            account: id,
            request: AccountRequest::SubscribeChannel {
                channel_id: ChannelId(6),
                name: "random".to_owned(),
            },
        }]);
        assert!(pending(&host).is_empty());
    }

    #[test]
    fn deep_links_switch_accounts_and_open_the_conversation() {
        let (mut host, _, id) = notify_host();
        let other = AccountId("acct-other".to_owned());
        host.app_state
            .accounts
            .push(AccountState::new(other.clone(), "https://other.zune.test/"));
        host.app_state.active_account = Some(other);
        host.view.login.open = true;
        let link = format!("piluz://conversation/{}/dm/10,11", id.0);
        assert!(host.handle_deep_link(&link));
        assert_eq!(host.app_state.active_account, Some(id.clone()));
        let dm = ConversationKey::direct_message([UserId(10), UserId(11)]);
        assert_eq!(
            host.app_state.accounts[0].active_view,
            Some(ActiveView::for_conversation(dm))
        );
        assert!(!host.view.login.open);

        // The Account is active already, so no switch closes the picker.
        host.view
            .open_overlay(zui::ActiveOverlay::DmPicker(zui::DmPickerState::new()));
        host.view.open_settings();
        assert!(host.handle_deep_link(&link));
        assert!(host.view.dm_picker().is_none() && !host.view.is_settings_open());
        // In a narrow window an open sidebar would cover the Conversation.
        host.view.sidebar_open = Some(true);
        assert!(host.handle_deep_link(&link));
        assert_eq!(host.view.sidebar_open, None);
        assert!(!host.handle_deep_link("piluz://conversation/acct-missing/dm/10"));
        assert!(!host.handle_deep_link("https://chat.zune.test/"));
    }

    /// A link opens between two polls, and both Accounts have the Topic it names.
    #[test]
    fn a_deep_link_leaves_typed_text_and_sends_in_their_own_account()
    -> Result<(), Box<dyn std::error::Error>> {
        for send in [false, true] {
            let mut m = media_host()?;
            let (a, b) = (m.a.clone(), m.b.clone());
            m.connect(&a)?;
            let Some(key) = m.host.view.active_draft_key() else {
                panic!("no Draft to write in");
            };
            m.host.view.composer.body.replace_text("private to A");
            if send {
                m.host.view.submit_draft();
            }
            let link = format!("piluz://conversation/{}/channel/5/topic/images", b.0);
            assert!(m.host.handle_incoming_url(&link));
            assert_eq!(m.host.app_state.active_account.as_ref(), Some(&b));
            m.host.poll_once();
            assert_eq!(m.host.view.active_draft_key().as_ref(), Some(&key));
            assert!(m.host.view.composer.body.text.is_empty());

            let [in_a, in_b] = [0, 1].map(|i| &m.host.app_state.accounts[i]);
            let text = zmodel::DraftText("private to A".to_owned());
            let bodies = |entries: &[OutboxEntry]| -> Vec<String> {
                entries.iter().map(|e| e.body.clone()).collect()
            };
            let (drafts, outbox) = if send {
                (vec![], vec![text.0.clone()])
            } else {
                (vec![(key.clone(), text)], vec![])
            };
            assert!(in_a.drafts.iter().eq(drafts.iter().map(|(k, t)| (k, t))));
            assert_eq!(bodies(&in_a.outbox), outbox);
            assert_eq!(in_a.send_state.is_sending(), send);
            assert!(in_b.drafts.is_empty() && in_b.outbox.is_empty());
            m.host.shutdown();
            assert_eq!(m.res(&a).store.load_drafts()?, drafts);
            assert_eq!(bodies(&m.res(&a).outbox.load()?), outbox);
            assert!(m.res(&b).store.load_drafts()?.is_empty());
            assert!(m.res(&b).outbox.load()?.is_empty());
        }
        Ok(())
    }

    /// What the user does before the view shows the next Account was meant for the removed one.
    #[test]
    fn actions_after_a_removal_never_reach_the_next_account()
    -> Result<(), Box<dyn std::error::Error>> {
        for back in [false, true] {
            let mut m = media_host()?;
            let (a, b) = (m.a.clone(), m.b.clone());
            let edit = |m: &MediaHost, text: &str| UiAction::EditDraft {
                key: m.host.view.active_draft_key().unwrap_or_else(|| {
                    panic!("no Draft to write in");
                }),
                text: zmodel::DraftText(text.to_owned()),
            };
            let mut actions = vec![UiAction::RemoveAccount(a.clone()), edit(&m, "for A")];
            if back {
                actions.extend([UiAction::SelectAccount(b.clone()), edit(&m, "for B")]);
            }
            for action in actions {
                m.host.view.push_action(action);
            }
            m.host.poll_once();
            assert_eq!(m.host.app_state.accounts.len(), 1);
            let drafts: Vec<_> = m.host.app_state.accounts[0].drafts.values().collect();
            assert_eq!(drafts.len(), usize::from(back));
            assert!(drafts.iter().all(|d| d.0 == "for B"));
        }
        Ok(())
    }

    #[test]
    fn a_deep_link_to_an_account_removed_just_before_does_nothing()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        let (a, b) = (m.a.clone(), m.b.clone());
        let link = |id: &AccountId| format!("piluz://conversation/{}/channel/5/topic/images", id.0);
        m.host.view.push_action(UiAction::RemoveAccount(a.clone()));
        assert!(!m.host.handle_deep_link(&link(&a)));
        assert_eq!(m.host.app_state.active_account, Some(b.clone()));
        assert_eq!(m.host.view.organizations.len(), 1);

        m.host.view.push_action(UiAction::RemoveAccount(b.clone()));
        assert!(!m.host.handle_deep_link(&link(&b)));
        assert!(m.host.view.login.open, "the login form stays");
        Ok(())
    }

    /// A sign-in that wrote its key before the removal got to delete it keeps that key.
    #[test]
    fn a_sign_in_calls_off_the_deletion_of_its_key() -> Result<(), Box<dyn std::error::Error>> {
        for signs_in in [false, true] {
            let mut m = media_host()?;
            let a = m.a.clone();
            m.host.vault.secret_store().set(a.as_str(), "key")?;
            // The sign-in holds this from before it writes its key.
            let key_guard = m.host.vault.key_writes().try_lock_owned()?;
            m.host.remove_account(a.clone());
            if signs_in {
                let register = r#"{"result":"success","msg":"","queue_id":"q","last_event_id":-1,
                    "zulip_feature_level":400,"user_id":1}"#;
                m.host.finish_login(LoginSuccess {
                    entry: AccountIndexEntry {
                        account_id: a.clone(),
                        realm_url: m.realm.to_string(),
                        display_name: "Owner".to_owned(),
                        user_id: UserId(1),
                        realm_icon_url: None,
                    },
                    register: serde_json::from_str(register)?,
                    client: AccountClient::zulip(ZulipClient::new(Credentials {
                        realm_url: m.realm.clone(),
                        username: "media@zune.test".to_owned(),
                        api_key: SecretString::new("M5mediaKEYq1w2e3r4t5y6u7i8o9p0ZX".to_owned()),
                    })?),
                    key_guard,
                });
                assert_eq!(m.host.view.login.error, None);
            } else {
                assert!(m.host.vault.secret_store().get(a.as_str())?.is_some());
                drop(key_guard);
            }
            // Waits for the removal.
            m.host.shutdown();
            assert_eq!(
                m.host.vault.secret_store().get(a.as_str())?.is_some(),
                signs_in
            );
        }
        Ok(())
    }

    fn index_entry(id: &AccountId, realm_url: &str) -> AccountIndexEntry {
        AccountIndexEntry {
            account_id: id.clone(),
            realm_url: realm_url.to_owned(),
            display_name: "Zune Chat".to_owned(),
            user_id: UserId(1),
            realm_icon_url: None,
        }
    }

    /// Only the rows the Inbox lists read their preview from the cache, until a search needs all.
    #[test]
    fn a_start_reads_the_previews_of_one_page() -> Result<(), Box<dyn std::error::Error>> {
        let data = tempfile::tempdir()?;
        let id = AccountId("acct-many".to_owned());
        let with = |user| ConversationKey::direct_message([UserId(1), UserId(user)]);
        let mut index = AccountIndex::load(data.path())?;
        index.upsert(index_entry(&id, "https://chat.zune.test/"))?;
        index.save()?;
        {
            let mut store = AccountStore::open(account_db_path(data.path(), &id)?)?;
            let mut acct = AccountState::new(id.clone(), "https://chat.zune.test/");
            acct.user_id = Some(UserId(1));
            let mut messages = Vec::new();
            // Person 200 wrote last.
            for user in 101..=200 {
                acct.note_dm(with(user), MessageId(user));
                messages.push(StoredMessage {
                    id: MessageId(user),
                    conversation: with(user),
                    sender_id: UserId(user),
                    sender_name: format!("Person {user}"),
                    timestamp: 1_797_758_100,
                    content_html: String::new(),
                    plain_text: format!("hello from {user}"),
                    flags: vec!["read".to_owned()],
                    last_edit_timestamp: None,
                    reactions: Vec::new(),
                    submessages: Vec::new(),
                });
            }
            store.upsert_messages(&messages)?;
            store.save_sidebar_snapshot(&snapshot_of(&acct))?;
            // An old one is open.
            let open = serde_json::to_string(&with(103))?;
            store.set_sync_value(ACTIVE_CONVERSATION_KEY, &open)?;
        }
        let mut host = AppHost::new_offline(
            data.path().to_path_buf(),
            Arc::new(MemorySecretStore::new()),
        );
        let read = |host: &AppHost| -> Vec<u64> {
            let dms = host.app_state.accounts[0].dm_conversations.iter();
            let read = dms.filter_map(|d| d.preview.as_ref());
            read.map(|p| p.message_id.0).collect()
        };
        assert_eq!(host.app_state.accounts[0].dm_conversations.len(), 100);
        let preview_start = 201 - zui::DM_INBOX_PREVIEW as u64;
        let mut expected: Vec<u64> = (preview_start..=200).rev().collect();
        expected.push(103);
        assert_eq!(read(&host), expected);
        let shown = |host: &AppHost, user| {
            let mut rows = host.view.sidebar.direct_messages.iter();
            let row = rows.find(|r| r.key == with(user))?;
            row.preview_snippet.clone()
        };
        assert_eq!(shown(&host, 200).as_deref(), Some("hello from 200"));
        assert_eq!(shown(&host, 103).as_deref(), Some("hello from 103"));
        assert_eq!(shown(&host, 150), None);
        host.poll_once();
        assert!(!host.poll_once(), "nothing is left to read");
        assert_eq!(read(&host).len(), zui::DM_INBOX_PREVIEW + 1);

        // The next poll reads the rest, and the search finds the message.
        host.view.dm_inbox_search.replace_text("from 150");
        host.view.refresh_dm_inbox();
        assert!(host.poll_once(), "drawn again");
        assert_eq!(read(&host).len(), 100);
        assert_eq!(shown(&host, 150).as_deref(), Some("hello from 150"));
        Ok(())
    }

    #[test]
    fn an_account_whose_cache_did_not_open_can_be_removed() -> Result<(), Box<dyn std::error::Error>>
    {
        // Broken are the database, or the directory of the images.
        for broken_db in [true, false] {
            let data = tempfile::tempdir()?;
            let id = AccountId("acct-a".to_owned());
            let mut index = AccountIndex::load(data.path())?;
            index.upsert(index_entry(&id, "https://chat.zune.test/"))?;
            index.save()?;
            let db = account_db_path(data.path(), &id)?;
            drop(AccountStore::open(&db)?);
            let media = data.path().join("media").join(id.as_str());
            if broken_db {
                std::fs::write(&db, b"not a database, but long enough to have a header")?;
                std::fs::create_dir_all(&media)?;
                std::fs::write(media.join("x.bin"), b"x")?;
            } else {
                std::fs::create_dir_all(data.path().join("media"))?;
                std::fs::write(&media, b"not a directory")?;
            }
            let secrets = Arc::new(MemorySecretStore::new());
            let creds = StoredCredentials {
                username: "owner@zune.test".to_owned(),
                api_key: "L4cacheKEYq1w2e3r4t5y6u7i8o9p0ZX".to_owned(),
            };
            zplatform::store_credentials(secrets.as_ref(), id.as_str(), &creds)?;

            let mut host = AppHost::new_offline(data.path().to_path_buf(), secrets.clone());
            assert!(host.vault.is_empty());
            assert_eq!(host.view.organizations.len(), 1);
            let [acct] = host.app_state.accounts.as_slice() else {
                panic!("the Account is not listed");
            };
            assert_eq!((&acct.id, acct.user_id), (&id, Some(UserId(1))));
            assert_eq!(acct.realm_name, "Zune Chat");
            assert_eq!(
                acct.write_error.as_ref().and_then(WriteError::text),
                Some(CACHE_UNREADABLE)
            );
            assert!(!CACHE_UNREADABLE.contains(['/', '\\']));
            // No client is made for it: nothing could keep what a supervisor fetches.
            host.start_runtime(Some(Arc::new(|| {})));
            std::thread::sleep(Duration::from_millis(100));
            assert!(host.events_rx.is_empty());

            if !broken_db {
                // `MediaCache` refuses a file where its directory should be.
                std::fs::remove_file(&media)?;
            }
            host.view.push_action(UiAction::RemoveAccount(id.clone()));
            host.poll_once();
            assert!(!db.exists() && !media.exists());
            assert!(host.app_state.accounts.is_empty() && host.view.login.open);
            drop(host);
            assert_eq!(secrets.get(id.as_str())?, None);
            let index = AccountIndex::load(data.path())?;
            assert!(index.entries().is_empty() && index.pending_removals().is_empty());
            let store = AccountStore::open(&db)?;
            assert_eq!(store.stats()?.message_count, 0);
        }
        Ok(())
    }

    /// Lists both Accounts of `m` in `accounts.json`.
    fn list_accounts(m: &mut MediaHost) -> Result<(), StoreError> {
        let mut index = AccountIndex::load(m._data.path())?;
        for (id, user_id) in [(&m.a, 1), (&m.b, 2)] {
            index.upsert(AccountIndexEntry {
                user_id: UserId(user_id),
                ..index_entry(id, m.realm.as_str())
            })?;
        }
        index.save()?;
        m.host.vault.set_index(index);
        Ok(())
    }

    #[test]
    fn a_removal_that_is_not_saved_shows_an_error() -> Result<(), Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        list_accounts(&mut m)?;
        let (a, b) = (m.a.clone(), m.b.clone());
        // Nothing can be renamed over a directory.
        let file = m._data.path().join(AccountIndex::FILE_NAME);
        std::fs::remove_file(&file)?;
        std::fs::create_dir(&file)?;
        assert!(!LIST_NOT_SAVED.contains(['/', '\\']));

        m.host.view.push_action(UiAction::RemoveAccount(a));
        m.host.poll_once();
        let next = &m.host.app_state.accounts[0];
        assert_eq!(
            (
                &next.id,
                next.write_error.as_ref().and_then(WriteError::text)
            ),
            (&b, Some(LIST_NOT_SAVED))
        );
        assert_eq!(
            m.host
                .view
                .composer
                .write_error
                .as_ref()
                .and_then(WriteError::text),
            Some(LIST_NOT_SAVED)
        );
        assert_eq!(m.host.view.login.error, None);

        m.host.view.push_action(UiAction::RemoveAccount(b));
        m.host.poll_once();
        assert!(m.host.app_state.accounts.is_empty() && m.host.view.login.open);
        assert_eq!(m.host.view.login.error.as_deref(), Some(LIST_NOT_SAVED));
        Ok(())
    }

    /// `shutdown` can come before the poll that would have saved the sidebar.
    #[test]
    fn shutting_down_saves_a_changed_sidebar() -> Result<(), Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        let a = m.a.clone();
        let topics = vec![TopicSummary {
            name: "late news".to_owned(),
            max_message_id: MessageId(9),
        }];
        let signal = SyncSignal::Response(AccountResponse::TopicsLoaded {
            channel_id: ChannelId(5),
            topics,
        });
        m.host.on_signal(a.clone(), signal);
        m.host.shutdown();
        let data_dir = m
            .host
            .vault
            .data_dir()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let store = AccountStore::open(account_db_path(&data_dir, &a)?)?;
        let saved = TopicSummary {
            name: "late news".to_owned(),
            max_message_id: MessageId(9),
        };
        assert_eq!(
            store.load_sidebar_snapshot()?.topics,
            [(ChannelId(5), vec![saved])]
        );
        Ok(())
    }

    #[test]
    fn a_visibility_policy_event_replaces_the_topic_whatever_its_case()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        let a = m.a.clone();
        if let Some(acct) = m.host.app_state.account_mut(&a) {
            acct.unread
                .set_topic_policy(ChannelId(5), "Équipe", zmodel::VisibilityPolicy::Muted);
            acct.unread
                .set_topic_policy(ChannelId(5), "Release", zmodel::VisibilityPolicy::Muted);
            acct.unread
                .set_topic_policy(ChannelId(6), "Release", zmodel::VisibilityPolicy::Muted);
        }
        for (id, topic, policy) in [(1, "équipe", 3), (2, "RELEASE", 0)] {
            let envelope = serde_json::from_value(serde_json::json!({
                "id": id, "type": "user_topic", "stream_id": 5, "topic_name": topic,
                "last_updated": 1, "visibility_policy": policy
            }))?;
            m.host.on_signal(a.clone(), SyncSignal::Event(envelope));
        }
        m.host.mark_snapshot_dirty(a.clone());
        m.host.shutdown();
        let data_dir = m
            .host
            .vault
            .data_dir()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let store = AccountStore::open(account_db_path(&data_dir, &a)?)?;
        assert_eq!(
            store.load_sidebar_snapshot()?.user_topics,
            [
                (
                    ChannelId(5),
                    "équipe".to_owned(),
                    zmodel::VisibilityPolicy::Followed
                ),
                (
                    ChannelId(6),
                    "release".to_owned(),
                    zmodel::VisibilityPolicy::Muted
                ),
            ]
        );
        Ok(())
    }

    #[derive(Clone, Default)]
    struct LogBuf(Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for LogBuf {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let mut log = self
                .0
                .lock()
                .map_err(|_| std::io::Error::other("poisoned"))?;
            log.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_second_shutdown_does_nothing() -> Result<(), Box<dyn std::error::Error>> {
        let subscriber = |log: &LogBuf| {
            let writer = log.clone();
            zplatform::logging::build_redacting_subscriber(
                move || writer.clone(),
                tracing::level_filters::LevelFilter::INFO,
            )
        };
        // `tracing` keeps for each log line whether anyone listens. If another test's thread is the
        // first to reach the line while the only subscriber is this thread's, it keeps a no. A new
        // subscriber has it ask again, so let the line be reached once before the one that counts.
        let mut first = media_host()?;
        tracing::subscriber::with_default(subscriber(&LogBuf::default()), || {
            first.host.shutdown();
        });
        let mut m = media_host()?;
        let log = LogBuf::default();
        tracing::subscriber::with_default(subscriber(&log), || {
            m.host.shutdown();
            // A second pass over the stores would take this out.
            m.host.mark_snapshot_dirty(m.a.clone());
            m.host.shutdown();
            assert_eq!(m.host.dirty_snapshots.len(), 1);
            drop(m);
        });
        let log = log.0.lock().map(|log| log.clone()).unwrap_or_default();
        let log = String::from_utf8_lossy(&log);
        assert_eq!(log.matches("network stopped").count(), 1, "{log}");
        Ok(())
    }

    /// Where the opener in [`the_url_opener_gets_no_update_variables`] writes its environment.
    #[cfg(unix)]
    const OPENER_PROBE: &str = "PILUZ_TEST_OPENER_PROBE";

    /// The child process of the test below. Does nothing in a normal test run.
    #[cfg(unix)]
    #[test]
    fn opener_child_opens_a_link() -> Result<(), Box<dyn std::error::Error>> {
        let Some(probe) = std::env::var_os(OPENER_PROBE).map(PathBuf::from) else {
            return Ok(());
        };
        // As after an update: Piluz itself still has them.
        assert!(std::env::var_os("RUNE_UPDATE_WAIT_FD").is_some());
        assert!(open_external(&Url::parse("https://chat.zune.test/")?));
        let deadline = Instant::now() + Duration::from_secs(30);
        while !probe.exists() {
            assert!(Instant::now() < deadline, "the opener never ran");
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }

    /// Runs [`open_external`] in a child process that has the variables the update helper sets,
    /// because changing this process's environment is `unsafe`.
    #[cfg(unix)]
    #[test]
    fn the_url_opener_gets_no_update_variables() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir()?;
        let probe = dir.path().join("env");
        for name in ["xdg-open", "open"] {
            let opener = dir.path().join(name);
            let script = format!(
                "#!/bin/sh\n/usr/bin/env >\"${OPENER_PROBE}.part\"\n\
                 /bin/mv \"${OPENER_PROBE}.part\" \"${OPENER_PROBE}\"\n"
            );
            std::fs::write(&opener, script)?;
            std::fs::set_permissions(&opener, std::fs::Permissions::from_mode(0o755))?;
        }
        let handoff = [
            "RUNE_UPDATE_READY_FD",
            "RUNE_UPDATE_WAIT_FD",
            "RUNE_UPDATE_STDERR_PIPE",
            "RUNE_UPDATE_WARMED",
            "RUNE_UPDATE_PREV_PID",
            "RUNE_RELAUNCH_AFTER",
            "RUNE_READY_DIR",
            // One this Piluz does not know by name.
            "RUNE_UPDATE_ADDED_LATER",
        ];
        let output = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", "host::tests::opener_child_opens_a_link"])
            .env("PATH", dir.path())
            .env(OPENER_PROBE, &probe)
            .env("PILUZ_TEST_KEPT", "kept")
            .envs(handoff.map(|name| (name, "7")))
            .output()?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{stdout}");
        assert!(
            stdout.contains("1 passed"),
            "the child ran no test: {stdout}"
        );

        let seen = std::fs::read_to_string(&probe)?;
        let has = |name: &str| seen.lines().any(|l| l.split('=').next() == Some(name));
        for name in handoff {
            assert!(!has(name), "{name} reached the opener");
        }
        assert!(seen.lines().any(|l| l == "PILUZ_TEST_KEPT=kept"));
        Ok(())
    }

    #[test]
    fn a_linked_message_is_followed_to_its_renamed_topic() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut m = media_host()?;
        let a = m.a.clone();
        m.connect(&a)?;
        m.host.app_state.accounts[0]
            .channels
            .insert(ChannelId(5), channel(5, "general"));
        let link = format!("{}#narrow/channel/5-general/topic/plans/near/3", m.realm);
        click(&mut m.host, &link);
        m.host.poll_once();
        // The server never answers this host, so the answers are given here. The old name has
        // nothing left.
        respond(
            &mut m.host,
            &a,
            AccountResponse::MessageLocated {
                message_id: MessageId(3),
                result: Ok(Box::new(topic_dto(3, "\u{2714} plans"))),
            },
        );
        respond(&mut m.host, &a, linked_page("\u{2714} plans", [2, 3]));
        m.host.poll_once();
        let resolved = ConversationKey::channel_topic(ChannelId(5), "\u{2714} plans");
        assert_eq!(
            m.host.app_state.accounts[0].active_conversation,
            Some(resolved)
        );
        assert_eq!(m.host.view.selected_message(), Some(MessageId(3)));
        Ok(())
    }

    #[test]
    fn only_an_unplanned_new_queue_replaces_what_is_open() -> Result<(), Box<dyn std::error::Error>>
    {
        let registered = |planned_replacement| -> Result<SyncSignal, serde_json::Error> {
            let register = r#"{"result":"success","msg":"","queue_id":"q","last_event_id":-1,
                "zulip_feature_level":400,"user_id":1}"#;
            Ok(SyncSignal::Registered {
                response: Box::new(serde_json::from_str(register)?),
                planned_replacement,
            })
        };
        for planned in [true, false] {
            let mut m = media_host()?;
            let a = m.a.clone();
            m.connect(&a)?;
            let conv = ConversationKey::channel_topic(ChannelId(5), "images");
            m.host.reduce_and_run(ModelInput::Response {
                account: a.clone(),
                response: AccountResponse::HistoryLoaded {
                    conversation: conv,
                    messages: vec![dto(1, "Mock Friend")],
                    before_id: None,
                    found_oldest: true,
                    found_newest: true,
                },
            });
            assert!(!m.host.app_state.accounts[0].messages.is_awaiting_resync());
            m.host.on_signal(a.clone(), registered(planned)?);
            let resyncs = m.host.app_state.accounts[0].messages.is_awaiting_resync();
            assert_eq!(resyncs, !planned, "window");

            m.host
                .reduce_and_run(ModelInput::Ui(UiAction::OpenView(ActiveView::CombinedFeed)));
            let generation = m.host.app_state.accounts[0].feed_generation;
            m.host.reduce_and_run(ModelInput::Response {
                account: a.clone(),
                response: AccountResponse::FeedLoaded {
                    view: ActiveView::CombinedFeed,
                    generation,
                    messages: vec![dto(1, "Mock Friend")],
                    found_oldest: true,
                    found_newest: true,
                },
            });
            m.host.on_signal(a, registered(planned)?);
            let acct = &m.host.app_state.accounts[0];
            assert_eq!(acct.feed_loading, !planned, "feed");
            assert_eq!(acct.feed_messages.len(), usize::from(planned));
        }
        Ok(())
    }

    #[test]
    fn m4_writes_and_feeds_without_a_supervisor_settle_at_once() {
        let (mut host, _) = typing_host();
        let id = host.app_state.accounts[0].id.clone();
        host.app_state.active_account = Some(id.clone());
        host.app_state.accounts[0].connection = ConnectionState::Connected;
        host.view
            .push_action(UiAction::OpenView(ActiveView::Starred));
        host.poll_once();
        let acct = &host.app_state.accounts[0];
        assert_eq!(acct.active_view, Some(ActiveView::Starred));
        assert!(!acct.feed_loading, "offline feed stuck loading");

        host.run_effects(vec![Effect::Request {
            account: id.clone(),
            request: AccountRequest::MarkFlags {
                message_ids: vec![MessageId(1)],
                op: FlagOp::Add,
                flag: "read".to_owned(),
            },
        }]);
        assert_eq!(
            host.app_state.accounts[0]
                .write_error
                .as_ref()
                .and_then(WriteError::text),
            Some(OFFLINE_WRITE)
        );
        host.app_state.accounts[0].write_error = None;
        host.run_effects(vec![Effect::Request {
            account: id,
            request: AccountRequest::PostSubmessage {
                message_id: MessageId(1),
                msg_type: "widget".to_owned(),
                content: "{}".to_owned(),
            },
        }]);
        assert_eq!(
            host.app_state.accounts[0]
                .write_error
                .as_ref()
                .and_then(WriteError::text),
            Some(OFFLINE_WRITE)
        );
    }

    #[test]
    fn sidebar_snapshot_restores_custom_emoji_and_unsubscribed_channels() {
        let mut acct = AccountState::new(AccountId("a".to_owned()), "https://chat.zune.test/");
        let emoji = |id: &str, deactivated: bool| zmodel::CustomEmoji {
            id: id.to_owned(),
            name: format!("emoji-{id}"),
            source_url: format!("/e/{id}.png"),
            deactivated,
        };
        acct.set_custom_emoji(vec![emoji("2", true), emoji("1", false)]);
        for (id, subscribed) in [(5, true), (6, false)] {
            acct.channels.insert(
                ChannelId(id),
                zmodel::ChannelSummary {
                    id: ChannelId(id),
                    name: format!("channel-{id}"),
                    subscribed,
                    muted: true,
                    pinned: false,
                    color: None,
                    description: String::new(),
                    invite_only: false,
                },
            );
        }
        acct.users.insert(
            UserId(7),
            zmodel::UserSummary {
                id: UserId(7),
                full_name: "Gone".to_owned(),
                is_bot: false,
                is_active: false,
                avatar_url: None,
            },
        );
        let snap = snapshot_of(&acct);
        let mut restored = AccountState::new(acct.id.clone(), "https://chat.zune.test/");
        apply_snapshot(&mut restored, snap);
        assert_eq!(restored.custom_emoji, [emoji("1", false), emoji("2", true)]);
        assert_eq!(restored.channels, acct.channels);
        assert_eq!(restored.users, acct.users);
        assert_eq!(restored.unread.muted_channels(), [ChannelId(5)]);
    }

    #[test]
    fn a_scene_host_has_no_data_directory_and_never_starts() {
        let mut host = AppHost::new_scene();
        assert!(host.vault.data_dir().is_none() && !host.vault.has_index());
        assert!(host.offline_scene && host.vault.is_empty());
        assert!(host.app_state.accounts.is_empty());
        host.start_runtime(Some(Arc::new(|| {})));
        assert!(host.runtime.is_none());
    }

    #[test]
    fn inline_math_that_comes_back_after_a_rest_is_typeset() {
        let show = |html: &str| {
            let mut state = zui::demo_app_state();
            let messages = &mut state.accounts[0].messages;
            for id in [101, 102, 103, 104, 105] {
                if let Some(m) = messages.get_mut(MessageId(id)) {
                    m.body = Arc::new(zrender::parse_zulip_html(html, zui::DEMO_REALM));
                    m.widget = None;
                }
            }
            zui::PiluzViewState::from_app_state(&state)
        };
        let formula = "<p>so <span class=\"katex\"><math><semantics><mi>z</mi>\
             <annotation encoding=\"application/x-tex\">z_{hold}^2</annotation>\
             </semantics></math></span> holds</p>";
        let mut host = AppHost::new_scene();
        host.view = show(formula);
        host.poll_once();
        assert!(host.had_math, "inline math alone keeps the client awake");
        host.view = show("<p>no formulas</p>");
        host.poll_once();
        assert!(!host.had_math);

        host.view = show(formula);
        host.poll_once();
        assert!(host.had_math);
        let env = rune::Env::new(true, 1.0);
        let mut rt = rune::Runtime::new(host, crate::view, (1100.0, 760.0), env);
        let deadline = Instant::now() + Duration::from_secs(30);
        let typeset = |rt: &rune::Runtime<AppHost>| {
            rt.instances()
                .iter()
                .any(|q| q.kind() == Some(rune::render::Kind::Image))
        };
        while !typeset(&rt) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
            rt.update(|host, _| {
                host.poll_math();
            });
            rt.settle_all();
            rt.frame(1.0 / 60.0);
        }
        assert!(typeset(&rt), "the formula stayed as its TeX");
    }

    /// A 1x1 PNG.
    pub(crate) const PNG: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8,
        0xcf, 0xc0, 0xf0, 0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    /// Two Accounts on one Organization, each with a store and an open Topic whose message
    /// shows an upload (`upload`) and an image on another host (`foreign`).
    struct MediaHost {
        host: AppHost,
        a: AccountId,
        b: AccountId,
        realm: Url,
        upload: String,
        foreign: String,
        /// Accepts connections and never answers, so a supervisor stays busy registering and
        /// a fetch stays in flight.
        _server: std::net::TcpListener,
        _data: tempfile::TempDir,
    }

    fn media_host() -> Result<MediaHost, Box<dyn std::error::Error>> {
        let server = std::net::TcpListener::bind("127.0.0.1:0")?;
        let realm = Url::parse(&format!("http://{}/", server.local_addr()?))?;
        let upload = format!("{realm}user_uploads/2/shared.png");
        let foreign = "https://images.zune.test/foreign.png".to_owned();
        let data = tempfile::tempdir()?;
        let mut host = AppHost::empty(
            Some(data.path().to_path_buf()),
            Arc::new(MemorySecretStore::new()),
        );
        host.start_runtime(Some(Arc::new(|| {})));
        let conv = ConversationKey::channel_topic(ChannelId(5), "images");
        let html = format!("<p><img src=\"{upload}\"><img src=\"{foreign}\"></p>");
        let (a, b) = (
            AccountId("acct-a".to_owned()),
            AccountId("acct-b".to_owned()),
        );
        for id in [&a, &b] {
            let mut acct = AccountState::new(id.clone(), realm.as_str());
            acct.set_active_view(Some(ActiveView::for_conversation(conv.clone())));
            acct.messages.reset(Some(conv.clone()));
            acct.messages.upsert(MessageView {
                id: MessageId(1),
                sender_id: UserId(11),
                sender_name: "Mock Friend".to_owned(),
                timestamp: 1_797_758_100,
                conversation: conv.clone(),
                body: Arc::new(zrender::parse_zulip_html(&html, realm.as_str())),
                flags: vec!["read".to_owned()],
                widget: None,
                last_edit_timestamp: None,
                reactions: Vec::new(),
                submessages: Vec::new(),
            });
            host.app_state.accounts.push(acct);
            let AccountStores {
                store,
                outbox,
                media,
            } = AccountStores::open(data.path(), id)?;
            host.vault
                .insert_res(id.clone(), AccountRes::new(store, outbox));
            host.media.attach_account(id.clone(), media, realm.as_str());
        }
        host.app_state.active_account = Some(a.clone());
        host.view.sync_from_app_state(&host.app_state);
        assert_eq!(
            host.view.referenced_media_urls(),
            [upload.clone(), foreign.clone()]
        );
        Ok(MediaHost {
            host,
            a,
            b,
            realm,
            upload,
            foreign,
            _server: server,
            _data: data,
        })
    }

    impl MediaHost {
        /// The first Account's message that is being sent.
        fn sending(&self) -> String {
            let outbox = &self.host.app_state.accounts[0].outbox;
            let mut sending = outbox
                .iter()
                .filter(|e| matches!(e.state, OutboxState::Sending { .. }));
            match sending.next() {
                Some(entry) => entry.local_id.clone(),
                None => panic!("nothing is being sent: {outbox:?}"),
            }
        }

        fn res(&mut self, id: &AccountId) -> &mut AccountRes {
            match self.host.vault.res_mut(id) {
                Some(res) => res,
                None => panic!("no Account {id}"),
            }
        }

        /// Switches Organization as a click in the Org Switcher does, in one poll.
        fn select(&mut self, id: &AccountId) {
            self.host
                .view
                .push_action(UiAction::SelectAccount(id.clone()));
            self.host.poll_once();
            assert_eq!(self.host.app_state.active_account.as_ref(), Some(id));
        }

        fn supervise(&mut self, id: &AccountId) -> Result<(), Box<dyn std::error::Error>> {
            let client = AccountClient::zulip(ZulipClient::new(Credentials {
                realm_url: self.realm.clone(),
                username: "media@zune.test".to_owned(),
                api_key: SecretString::new("M5mediaKEYq1w2e3r4t5y6u7i8o9p0ZX".to_owned()),
            })?);
            self.host.spawn_supervisor(id, client);
            Ok(())
        }

        /// Gives Account `id` a supervisor and marks it connected. The supervisor reports
        /// `Connecting` once from its own thread and then waits for the server, which never
        /// answers. That report has to be handled first, or a later poll would take the Account
        /// offline again.
        fn connect(&mut self, id: &AccountId) -> Result<(), Box<dyn std::error::Error>> {
            self.supervise(id)?;
            let state = |m: &Self| m.host.app_state.account(id).map(|a| a.connection);
            let deadline = Instant::now() + Duration::from_secs(10);
            while state(self) != Some(ConnectionState::Connecting) {
                assert!(Instant::now() < deadline, "the supervisor did not start");
                self.host.poll_once();
                std::thread::sleep(Duration::from_millis(1));
            }
            let connected = SyncSignal::ConnectionState(ConnectionState::Connected);
            self.host.on_signal(id.clone(), connected);
            self.host.poll_once();
            assert_eq!(state(self), Some(ConnectionState::Connected));
            Ok(())
        }

        fn fail_fetch(&mut self, id: &AccountId, kind: zsync::MediaFetchErrorKind) {
            let url = self.upload.clone();
            self.host.on_signal(
                id.clone(),
                SyncSignal::MediaFetched {
                    url,
                    result: Err(zsync::MediaFetchError {
                        kind,
                        message: "no image".to_owned(),
                    }),
                },
            );
        }

        /// Polls until `url` is decoded, or fails after five seconds.
        fn shows(&mut self, url: &str) -> bool {
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                self.host.poll_once();
                if self.host.view.media.contains(url) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            false
        }
    }

    #[test]
    fn a_failed_fetch_in_one_account_does_not_block_another()
    -> Result<(), Box<dyn std::error::Error>> {
        // Account B has the image on disk.
        let mut m = media_host()?;
        let (a, b, upload) = (m.a.clone(), m.b.clone(), m.upload.clone());
        m.fail_fetch(&a, zsync::MediaFetchErrorKind::Permanent);
        assert!(m.host.media.is_failed(&a, &upload));
        m.host.media.cache_put(&b, &upload, PNG)?;
        m.select(&b);
        assert!(m.shows(&upload), "Account B reads its own cache");

        // Account B has to fetch it, and Account A may be fetching it too.
        for fail in [true, false] {
            let mut m = media_host()?;
            let (a, b, upload) = (m.a.clone(), m.b.clone(), m.upload.clone());
            if fail {
                m.fail_fetch(&a, zsync::MediaFetchErrorKind::Permanent);
            } else {
                m.host.media.insert_inflight_for_test(&a, upload.clone());
            }
            m.supervise(&b)?;
            m.select(&b);
            assert!(m.host.media.is_inflight(&b, &upload));
            assert_eq!(m.host.media.failed_len(&b), 0);
        }
        Ok(())
    }

    #[test]
    fn only_passing_media_failures_are_tried_again() -> Result<(), Box<dyn std::error::Error>> {
        let connected = SyncSignal::ConnectionState(ConnectionState::Connected);
        let retry = UiAction::RetryFailedFetches;
        for kind in [
            zsync::MediaFetchErrorKind::Transient,
            zsync::MediaFetchErrorKind::Permanent,
        ] {
            for reconnect in [true, false] {
                let mut m = media_host()?;
                let (a, upload) = (m.a.clone(), m.upload.clone());
                m.supervise(&a)?;
                m.fail_fetch(&a, kind);
                m.host.media.mark_dirty();
                m.host.poll_once();
                assert!(
                    m.host.media.inflight_urls(&a).is_empty(),
                    "{kind:?}: at once"
                );

                if reconnect {
                    m.host.on_signal(a.clone(), connected.clone());
                } else {
                    m.host.view.push_action(retry.clone());
                }
                m.host.poll_once();
                assert_eq!(
                    m.host.media.is_inflight(&a, &upload),
                    kind == zsync::MediaFetchErrorKind::Transient,
                    "{kind:?}: reconnected {reconnect}"
                );
            }
        }

        // Bytes that do not decode never will.
        let mut m = media_host()?;
        let (a, upload) = (m.a.clone(), m.upload.clone());
        m.host
            .decode_media(&a, upload.clone(), b"not an image".to_vec(), false);
        wait_for_failed_decode(&mut m, &a);
        m.host.on_signal(a.clone(), connected);
        assert!(m.host.media.is_failed(&a, &upload));
        Ok(())
    }

    /// Waits until the image at `upload` failed to decode.
    fn wait_for_failed_decode(m: &mut MediaHost, id: &AccountId) {
        let upload = m.upload.clone();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !m.host.media.is_failed(id, &upload) {
            assert!(Instant::now() < deadline, "the decode did not fail");
            m.host.poll_once();
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Uploads can have bytes after the image, which Rune's decoder refuses.
    #[test]
    fn a_png_with_trailing_bytes_is_shown() -> Result<(), Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        let (a, upload) = (m.a.clone(), m.upload.clone());
        let bytes = [PNG, &[0; 55_250]].concat();
        m.host.decode_media(&a, upload.clone(), bytes, false);
        assert!(m.shows(&upload));
        assert_eq!(
            m.host.view.media.pixels(&upload).map(rune::Pixels::size),
            Some((1, 1))
        );
        Ok(())
    }

    #[test]
    fn an_image_has_its_size_before_it_is_decoded() -> Result<(), Box<dyn std::error::Error>> {
        use crate::media::jpeg::samples::BASELINE;
        for fetched in [true, false] {
            let mut m = media_host()?;
            let (a, b, upload) = (m.a.clone(), m.b.clone(), m.upload.clone());
            // An image on its own has a placeholder. One in a line of text is only a label.
            Arc::make_mut(&mut m.host.view.conversation.messages[0].body).blocks =
                vec![zrender::Block::Image {
                    src: upload.clone(),
                    href: None,
                    alt: String::new(),
                    dimensions: None,
                    placeholder: false,
                }];
            let version = m.host.view.messages_version;
            let loaded = |m: &mut MediaHost, id: &AccountId| {
                let signal = SyncSignal::MediaFetched {
                    url: upload.clone(),
                    result: Ok(BASELINE.to_vec()),
                };
                m.host.on_signal(id.clone(), signal);
            };
            // Another Account's image says nothing about this one's.
            loaded(&mut m, &b);
            assert_eq!(m.host.view.media.dimensions_len(), 0);
            assert_eq!(m.host.view.messages_version, version);

            if fetched {
                loaded(&mut m, &a);
            } else {
                m.host.media.cache_put(&a, &upload, BASELINE)?;
                m.host.request_media();
            }
            // Only a poll takes the decoded image.
            assert!(m.host.view.media.is_empty());
            let known = m.host.view.media.dimensions(&upload);
            assert_eq!(known, Some((16, 16)), "fetched {fetched}");
            assert!(m.host.view.messages_version > version);

            let version = m.host.view.messages_version;
            loaded(&mut m, &a);
            assert_eq!(m.host.view.messages_version, version, "known already");
        }
        Ok(())
    }

    /// Zulip's thumbnails can hold `FF C4 00 02`, which Rune's decoder refuses.
    #[test]
    fn jpegs_with_empty_huffman_tables_are_shown() -> Result<(), Box<dyn std::error::Error>> {
        use crate::media::jpeg::samples::{BASELINE, EMPTY_DHT, PROGRESSIVE, before_every_scan};
        for jpeg in [BASELINE, PROGRESSIVE] {
            let mut shown = Vec::new();
            for bytes in [jpeg.to_vec(), before_every_scan(jpeg, EMPTY_DHT)] {
                let mut m = media_host()?;
                let (a, upload) = (m.a.clone(), m.upload.clone());
                m.host.decode_media(&a, upload.clone(), bytes, false);
                assert!(m.shows(&upload));
                let Some(image) = m.host.view.media.pixels(&upload) else {
                    return Err("decoded image missing".into());
                };
                assert_eq!(image.size(), (16, 16));
                shown.push(image.clone());
            }
            assert_eq!(shown[0].rgba(), shown[1].rgba(), "the same picture");
        }
        Ok(())
    }

    #[test]
    fn images_that_will_not_load_say_so() -> Result<(), Box<dyn std::error::Error>> {
        const EXTERNAL: Option<MediaPlaceholder> = Some(MediaPlaceholder::External);
        const UNAVAILABLE: Option<MediaPlaceholder> = Some(MediaPlaceholder::Unavailable);
        // Offline, and without a runtime to decode with.
        for runtime in [true, false] {
            let mut m = media_host()?;
            let (a, upload, foreign) = (m.a.clone(), m.upload.clone(), m.foreign.clone());
            if !runtime {
                m.host.media.set_decoder(None);
            }
            m.host.media.mark_dirty();
            assert!(m.host.poll_once(), "the captions are redrawn");
            assert_eq!(m.host.view.media.placeholder(&foreign), EXTERNAL);
            assert_eq!(m.host.view.media.placeholder(&upload), None);
            assert!(m.host.media.inflight_urls(&a).is_empty());
        }

        // Online, only the upload is fetched.
        let mut m = media_host()?;
        let (a, b) = (m.a.clone(), m.b.clone());
        let (upload, foreign) = (m.upload.clone(), m.foreign.clone());
        m.connect(&a)?;
        m.host.media.mark_dirty();
        m.host.poll_once();
        assert_eq!(
            m.host.media.inflight_urls(&a),
            std::slice::from_ref(&upload)
        );
        assert_eq!(m.host.view.media.placeholder(&foreign), EXTERNAL);
        assert_eq!(m.host.view.media.placeholder(&upload), None);

        // A failure that may pass keeps the image loading, one that will not does not.
        m.fail_fetch(&a, zsync::MediaFetchErrorKind::Transient);
        assert_eq!(m.host.view.media.placeholder(&upload), None);
        m.fail_fetch(&a, zsync::MediaFetchErrorKind::Permanent);
        assert_eq!(m.host.view.media.placeholder(&upload), UNAVAILABLE);
        m.host.view.push_action(UiAction::RetryFailedFetches);
        m.host.poll_once();
        assert_eq!(m.host.view.media.placeholder(&upload), UNAVAILABLE);

        // The other Organization has not failed, and this one still has on return.
        m.select(&b);
        assert_eq!(m.host.view.media.placeholder(&upload), None);
        assert_eq!(m.host.view.media.placeholder(&foreign), EXTERNAL);
        // A failure that arrives for the Organization in the background is not shown.
        m.fail_fetch(&a, zsync::MediaFetchErrorKind::Permanent);
        assert_eq!(m.host.view.media.placeholder(&upload), None);
        m.select(&a);
        assert_eq!(m.host.view.media.placeholder(&upload), UNAVAILABLE);

        // Bytes that are no image.
        let mut m = media_host()?;
        let a = m.a.clone();
        m.host
            .decode_media(&a, m.upload.clone(), b"not an image".to_vec(), false);
        wait_for_failed_decode(&mut m, &a);
        assert_eq!(m.host.view.media.placeholder(&m.upload), UNAVAILABLE);
        Ok(())
    }

    /// Zulip sends its own spinner, which is no upload, until it has made the thumbnail.
    #[test]
    fn a_pending_thumbnail_is_not_an_external_image() -> Result<(), Box<dyn std::error::Error>> {
        const SPINNER: &str = "static/images/loading/loader-black.svg";
        let html = format!(
            "<div class=\"message_inline_image\"><a href=\"/user_uploads/2/ab/photo.jpg\">\
             <img class=\"image-loading-placeholder\" src=\"/{SPINNER}\"></a></div>"
        );
        let mut m = media_host()?;
        let a = m.a.clone();
        let body = Arc::new(zrender::parse_zulip_html(&html, m.realm.as_str()));
        for acct in &mut m.host.app_state.accounts {
            if let Some(message) = acct.messages.get_mut(MessageId(1)) {
                message.body = body.clone();
            }
        }
        m.host.view.sync_from_app_state(&m.host.app_state);
        m.connect(&a)?;
        m.host.media.mark_dirty();
        m.host.poll_once();
        assert!(m.host.media.inflight_urls(&a).is_empty());

        let shown = |view: &PiluzViewState| {
            let env = rune::Env::new(true, 1.0);
            let mut rt = rune::Runtime::new(view.clone(), zui::view, (1100.0, 760.0), env);
            for _ in 0..12 {
                rt.settle_all();
                rt.frame(1.0 / 60.0);
            }
            let caption =
                |e: rune::ElementInfo| e.path.ends_with("m1/body/b0/caption").then_some(e.text);
            rt.elements().into_iter().find_map(caption).flatten()
        };
        assert_eq!(shown(&m.host.view).as_deref(), Some("Loading image..."));
        assert_eq!(m.host.view.media.placeholders_len(), 0);
        Ok(())
    }

    #[test]
    fn decode_errors_never_quote_the_file() {
        let error = |text: &str| rune::ImageError(text.to_owned());
        assert_eq!(
            crate::media::decode_error(&error("image decoder panicked: index 5 of [83, 69]")),
            "image decoder panicked"
        );
        assert_eq!(
            crate::media::decode_error(&error("invalid Huffman table")),
            "invalid Huffman table"
        );
    }

    /// What the user types and what finishes uploading while a message is on its way belongs to
    /// the next one, and a failure leaves every Draft alone.
    #[test]
    fn a_send_in_flight_leaves_later_text_and_other_drafts_alone()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        let a = m.a.clone();
        m.connect(&a)?;
        let Some(key) = m.host.view.active_draft_key() else {
            panic!("no Draft to write in");
        };
        // The way signals arrive, so that the view is redrawn after them.
        let deliver = |m: &mut MediaHost, signal| {
            let event = HostEvent::Sync(m.a.clone(), Box::new(signal));
            assert!(m.host.events_tx.send(event).is_ok());
            m.host.poll_once();
        };
        m.host.view.composer.body.replace_text("first");
        m.host.view.submit_draft();
        // Typed before the model has seen the submission.
        m.host.view.composer.body.replace_text("second");
        m.host.poll_once();
        let first = m.sending();
        assert_eq!(m.host.view.composer.body.text, "second");

        // The text and the finished upload reach the same round.
        m.host.view.composer.body.replace_text("second one");
        deliver(
            &mut m,
            SyncSignal::FileUploaded {
                key: key.clone(),
                filename: "plan.png".to_owned(),
                result: Ok("/user_uploads/2/plan.png".to_owned()),
            },
        );
        let draft = "second one [plan.png](/user_uploads/2/plan.png)";
        assert_eq!(m.host.view.composer.body.text.trim_end(), draft);
        m.host.view.composer.body.replace_text(draft);
        deliver(
            &mut m,
            SyncSignal::Response(AccountResponse::SendFinished {
                local_id: first,
                result: Ok(MessageId(2)),
            }),
        );
        assert_eq!(m.host.view.composer.body.text, draft);
        assert_eq!(
            m.host.app_state.accounts[0]
                .drafts
                .get(&key)
                .map(|d| d.0.as_str()),
            Some(draft)
        );

        // This one fails while another Conversation is open.
        m.host.view.submit_draft();
        m.host.poll_once();
        let second = m.sending();
        let other = ConversationKey::channel_topic(ChannelId(5), "elsewhere");
        m.host.view.push_action(UiAction::OpenConversation(other));
        m.host.poll_once();
        m.host.view.composer.body.replace_text("elsewhere");
        deliver(
            &mut m,
            SyncSignal::Response(AccountResponse::SendFinished {
                local_id: second.clone(),
                result: Err(SendFailure::Refused {
                    error: "HTTP 400".to_owned(),
                }),
            }),
        );
        assert_eq!(m.host.view.composer.body.text, "elsewhere");
        let acct = &m.host.app_state.accounts[0];
        assert_eq!(acct.send_state, zmodel::SendState::Idle);
        assert!(!acct.drafts.contains_key(&key));
        assert!(m.host.view.conversation.outbox.is_empty());

        // It waits in its own Conversation.
        let DraftKey::Conversation(conv) = key else {
            panic!("a reply was expected");
        };
        m.host.view.push_action(UiAction::OpenConversation(conv));
        m.host.poll_once();
        let row = &m.host.view.conversation.outbox;
        assert!(row.iter().any(|r| r.local_id == second && r.text == draft));
        assert_eq!(
            row[0].status,
            zui::OutboxStatus::Refused("HTTP 400".to_owned())
        );
        Ok(())
    }

    /// The first message of a new Topic opens it at once. The message comes back twice, as an event
    /// and as the result of the send, in either order, and is shown once at every step, before the
    /// server's page is there. The Account need not be on screen any more.
    #[test]
    fn a_new_topic_opens_with_its_message_whatever_comes_first()
    -> Result<(), Box<dyn std::error::Error>> {
        let launch = ConversationKey::channel_topic(ChannelId(5), "launch");
        let message = serde_json::json!({
            "id": 50, "sender_id": 10, "sender_full_name": "Mock User", "type": "stream",
            "stream_id": 5, "subject": "launch", "display_recipient": "general",
            "content": "<p>first post</p>", "timestamp": 1_797_758_200, "flags": ["read"]
        });
        for (event_first, switched) in [(true, false), (false, false), (true, true), (false, true)]
        {
            let mut m = media_host()?;
            let (a, b) = (m.a.clone(), m.b.clone());
            m.connect(&a)?;
            let before = m.host.app_state.accounts[0].active_conversation.clone();
            m.host
                .view
                .enter_new_topic(ChannelId(5), "general".to_owned());
            m.host.view.composer.new_topic.replace_text("launch");
            m.host.view.composer.body.replace_text("first post");
            m.host.view.submit_draft();
            m.host.poll_once();
            let local_id = m.sending();
            assert_eq!(m.host.view.conversation.key.as_ref(), Some(&launch));
            assert_eq!(m.host.view.conversation.outbox.len(), 1);
            let saved = m.res(&a).store.sync_value(ACTIVE_CONVERSATION_KEY)?;
            assert_eq!(saved, Some(serde_json::to_string(&launch)?));
            if switched {
                m.select(&b);
            }

            let event = SyncSignal::Event(serde_json::from_value(serde_json::json!({
                "id": 1, "type": "message", "flags": ["read"], "message": message,
                "local_message_id": local_id
            }))?);
            let finished = SyncSignal::Response(AccountResponse::SendFinished {
                local_id,
                result: Ok(MessageId(50)),
            });
            let page = SyncSignal::Response(AccountResponse::HistoryLoaded {
                conversation: launch.clone(),
                before_id: None,
                messages: vec![serde_json::from_value(message.clone())?],
                found_oldest: true,
                found_newest: true,
            });
            let deliver = |m: &mut MediaHost, signal| {
                let sent = m
                    .host
                    .events_tx
                    .send(HostEvent::Sync(a.clone(), Box::new(signal)));
                assert!(sent.is_ok());
                m.host.poll_once();
            };
            // The messages and those still on their way.
            let window = |m: &MediaHost| -> (Vec<u64>, usize) {
                let acct = &m.host.app_state.accounts[0];
                let messages = acct.messages.iter().map(|m| m.id.0).collect();
                (messages, acct.outbox.len())
            };
            assert_eq!(window(&m), (vec![], 1));
            if event_first {
                deliver(&mut m, event);
                assert_eq!(window(&m), (vec![50], 0));
                deliver(&mut m, finished);
            } else {
                deliver(&mut m, finished);
                assert_eq!(window(&m), (vec![], 1));
                deliver(&mut m, event);
            }
            assert!(m.res(&a).outbox.load()?.is_empty());
            let acct = &m.host.app_state.accounts[0];
            assert_eq!(acct.active_conversation.as_ref(), Some(&launch));
            assert!(acct.messages.is_awaiting_resync(), "the page is not there");
            assert_eq!(window(&m), (vec![50], 0), "event first: {event_first}");
            deliver(&mut m, page);
            assert_eq!(window(&m), (vec![50], 0), "event first: {event_first}");

            let on_screen = m.host.app_state.active_account.clone();
            assert_eq!(on_screen.as_ref(), Some(if switched { &b } else { &a }));
            if switched {
                assert_eq!(m.host.view.conversation.key, before);
                m.select(&a);
            }
            assert_eq!(m.host.view.conversation.key.as_ref(), Some(&launch));
            assert_eq!(m.host.view.conversation.messages.len(), 1);

            m.host.shutdown();
            let topics = m.res(&a).store.load_sidebar_snapshot()?.topics;
            let listed = topics.iter().flat_map(|(_, topics)| topics);
            let listed: Vec<_> = listed
                .map(|t| (t.name.as_str(), t.max_message_id.0))
                .collect();
            assert_eq!(listed, [("launch", 50)]);
        }
        Ok(())
    }

    #[test]
    fn a_refused_first_message_waits_in_its_new_topic() -> Result<(), Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        let a = m.a.clone();
        m.connect(&a)?;
        m.host
            .view
            .enter_new_topic(ChannelId(5), "general".to_owned());
        m.host.view.composer.new_topic.replace_text("launch");
        m.host.view.composer.body.replace_text("first post");
        m.host.view.submit_draft();
        m.host.poll_once();
        let local_id = m.sending();
        m.host.events_tx.send(HostEvent::Sync(
            a.clone(),
            Box::new(SyncSignal::Response(AccountResponse::SendFinished {
                local_id: local_id.clone(),
                result: Err(SendFailure::Refused {
                    error: "HTTP 400".to_owned(),
                }),
            })),
        ))?;
        m.host.poll_once();
        let launch = ConversationKey::channel_topic(ChannelId(5), "launch");
        assert_eq!(m.host.view.conversation.key.as_ref(), Some(&launch));
        assert_eq!(m.host.view.conversation.outbox.len(), 1);
        assert!(m.host.view.conversation.outbox[0].status.is_failed());

        // Cancel leaves the text in the new Topic's composer.
        let cancel = UiAction::CancelOutboxEntry(local_id);
        m.host.view.push_action(cancel);
        m.host.poll_once();
        assert_eq!(m.host.view.composer.body.text, "first post");
        assert!(m.host.view.conversation.outbox.is_empty());
        assert!(m.res(&a).outbox.load()?.is_empty());
        Ok(())
    }

    #[test]
    fn narrow_marks_carry_their_own_messages_for_rollback() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut m = media_host()?;
        let a = m.a.clone();
        m.connect(&a)?;
        for (id, channel) in [(11, 5), (12, 6)] {
            m.host.app_state.accounts[0].unread.add_channel_message(
                MessageId(id),
                ChannelId(channel),
                "t",
            );
        }
        for channel in [5, 6] {
            let action = UiAction::MarkChannelRead(ChannelId(channel));
            m.host.reduce_and_run(ModelInput::Ui(action));
        }
        let unread = |m: &MediaHost| m.host.app_state.accounts[0].unread.unread_message_ids();
        assert!(unread(&m).is_empty());
        // Each request carries its own channel narrow and rollback message IDs.
        let sent: Vec<(Option<zapi::NarrowTerm>, Vec<MessageId>)> = m
            .host
            .vault
            .sent_commands
            .iter()
            .filter_map(|c| match c {
                SyncCommand::Request(AccountRequest::MarkFlagsForNarrow {
                    message_ids,
                    request,
                }) => Some((request.narrow.first().cloned(), message_ids.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            sent,
            [
                (Some(zapi::NarrowTerm::channel(5)), vec![MessageId(11)]),
                (Some(zapi::NarrowTerm::channel(6)), vec![MessageId(12)]),
            ]
        );

        let finish = |m: &mut MediaHost, message_ids: Vec<MessageId>, result| {
            let signal = SyncSignal::Response(AccountResponse::FlagsUpdated {
                message_ids,
                op: FlagOp::Add,
                flag: "read".to_owned(),
                result,
            });
            m.host.on_signal(a.clone(), signal);
        };
        finish(&mut m, vec![MessageId(11)], Ok(()));
        assert!(unread(&m).is_empty());
        finish(&mut m, vec![MessageId(12)], Err("HTTP 400".to_owned()));
        assert_eq!(unread(&m), [MessageId(12)], "the second request's message");
        Ok(())
    }

    #[test]
    fn a_refusal_from_a_replaced_supervisor_is_ignored() -> Result<(), Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        let a = m.a.clone();
        let refused = || SyncSignal::AuthFailed("unauthorized".to_owned());
        m.supervise(&a)?;
        m.host.on_signal(a.clone(), refused());
        assert!(m.res(&a).supervisor.is_some());
        assert!(m.host.view.shared.sign_in_required.is_empty());

        m.res(&a).supervisor = None;
        m.host.on_signal(a.clone(), refused());
        assert_eq!(
            m.host.view.shared.sign_in_required.get(&a),
            Some(&SignInPrompt {
                realm_url: m.realm.to_string(),
                reason: SignInReason::AuthRejected,
            })
        );
        Ok(())
    }

    /// Reading the keychain can take as long as its unlock prompt stays open.
    #[test]
    fn a_missing_sign_in_reported_late_asks_for_nothing() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut m = media_host()?;
        let a = m.a.clone();
        let event = |account: &AccountId, reason| {
            HostEvent::Vault(VaultEvent::CredentialsUnavailable {
                account: account.clone(),
                reason,
            })
        };
        // The user signed in by hand meanwhile, or removed the Account.
        m.supervise(&a)?;
        m.host
            .handle_event(event(&a, SignInReason::MissingCredentials));
        let gone = AccountId("gone".to_owned());
        m.host
            .handle_event(event(&gone, SignInReason::KeychainError));
        assert!(m.host.view.shared.sign_in_required.is_empty());

        m.res(&a).supervisor = None;
        m.host.handle_event(event(&a, SignInReason::KeychainError));
        let asked: Vec<_> = m.host.view.shared.sign_in_required.iter().collect();
        let prompt = SignInPrompt {
            realm_url: m.realm.to_string(),
            reason: SignInReason::KeychainError,
        };
        assert_eq!(asked, [(&a, &prompt)]);
        Ok(())
    }

    #[test]
    fn credentials_read_late_never_replace_a_newer_sign_in()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        let (a, b, realm) = (m.a.clone(), m.b.clone(), m.realm.clone());
        let ready = |account: &AccountId| -> Result<HostEvent, zapi::ApiError> {
            Ok(HostEvent::Vault(VaultEvent::ClientReady {
                account: account.clone(),
                client: Box::new(AccountClient::zulip(ZulipClient::new(Credentials {
                    realm_url: realm.clone(),
                    username: "old@zune.test".to_owned(),
                    api_key: SecretString::new("M5mediaKEYq1w2e3r4t5y6u7i8o9p0ZX".to_owned()),
                })?)),
            }))
        };
        // The user signed in by hand meanwhile. A new supervisor would clear
        // `activity_reported`.
        m.supervise(&a)?;
        m.res(&a).activity_reported = Some(Instant::now());
        m.host.handle_event(ready(&a)?);
        assert!(m.res(&a).activity_reported.is_some(), "the newer one stays");
        assert!(m.host.is_supervised(&a));

        // The other Account waited for its credentials.
        assert!(!m.host.is_supervised(&b));
        m.host.handle_event(ready(&b)?);
        assert!(m.host.is_supervised(&b));

        // Removed meanwhile.
        m.host.vault.remove_res(&b);
        m.host.handle_event(ready(&b)?);
        assert!(!m.host.vault.contains(&b) && !m.host.is_supervised(&b));
        Ok(())
    }

    #[test]
    fn a_damaged_realm_url_is_not_blamed_on_the_keychain() -> Result<(), Box<dyn std::error::Error>>
    {
        let data = tempfile::tempdir()?;
        let secrets = Arc::new(MemorySecretStore::new());
        let mut host = AppHost::empty(Some(data.path().to_path_buf()), secrets.clone());
        let ids = ["not a url", "ftp://chat.zune.test/"]
            .map(|url| (AccountId(format!("acct-{}", url.len())), url));
        for (id, url) in &ids {
            let creds = StoredCredentials {
                username: "ada@zune.test".to_owned(),
                api_key: "M5mediaKEYq1w2e3r4t5y6u7i8o9p0ZX".to_owned(),
            };
            zplatform::store_credentials(secrets.as_ref(), id.as_str(), &creds)?;
            let AccountStores {
                store,
                outbox,
                media,
            } = AccountStores::open(data.path(), id)?;
            host.vault
                .insert_res(id.clone(), AccountRes::new(store, outbox));
            host.media.attach_account(id.clone(), media, url);
            host.app_state
                .accounts
                .push(AccountState::new(id.clone(), *url));
        }
        host.start_runtime(Some(Arc::new(|| {})));
        let deadline = Instant::now() + Duration::from_secs(10);
        while host.view.shared.sign_in_required.len() < ids.len() {
            assert!(Instant::now() < deadline, "nobody asked for a sign-in");
            host.poll_once();
            std::thread::sleep(Duration::from_millis(2));
        }
        for (id, _) in &ids {
            let reason = host.view.shared.sign_in_required.get(id).map(|p| p.reason);
            assert_eq!(reason, Some(SignInReason::MissingCredentials), "{id}");
        }
        Ok(())
    }

    /// The Account list can change between the check in [`login`] and the end of the sign-in.
    #[test]
    fn finishing_a_sign_in_refuses_an_id_taken_meanwhile() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut m = media_host()?;
        let a = m.a.clone();
        let data_dir = m
            .host
            .vault
            .data_dir()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let mut index = AccountIndex::load(&data_dir)?;
        let owner = AccountIndexEntry {
            account_id: a.clone(),
            realm_url: m.realm.to_string(),
            display_name: "Owner".to_owned(),
            user_id: UserId(8),
            realm_icon_url: None,
        };
        index.upsert(owner.clone())?;
        index.save()?;
        m.supervise(&a)?;

        let register = r#"{"result":"success","msg":"","queue_id":"q","last_event_id":-1,
            "zulip_feature_level":400,"user_id":1}"#;
        m.host.finish_login(LoginSuccess {
            entry: AccountIndexEntry {
                realm_url: "https://z0.evil.test/".to_owned(),
                user_id: UserId(1),
                ..owner.clone()
            },
            register: serde_json::from_str(register)?,
            client: AccountClient::zulip(ZulipClient::new(Credentials {
                realm_url: m.realm.clone(),
                username: "media@zune.test".to_owned(),
                api_key: SecretString::new("M5mediaKEYq1w2e3r4t5y6u7i8o9p0ZX".to_owned()),
            })?),
            key_guard: m.host.vault.key_writes().try_lock_owned()?,
        });
        assert_eq!(m.host.view.login.error.as_deref(), Some(ID_TAKEN));
        assert_eq!(AccountIndex::load(&data_dir)?.entries(), [owner]);
        assert_eq!(m.host.app_state.accounts.len(), 2);
        let kept = &m.host.app_state.accounts[0];
        assert!(kept.realm_url == m.realm.as_str() && !kept.messages.is_empty());
        let supervisor = m.res(&a).supervisor.as_ref();
        assert!(supervisor.is_some_and(|s| !s.is_stopped()));
        Ok(())
    }

    /// A host whose first Account shows a message with the custom emoji it returns.
    fn emoji_host() -> Result<(MediaHost, String), Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        let (a, realm) = (m.a.clone(), m.realm.to_string());
        let emoji = format!("{realm}user_avatars/2/emoji/images/1.png");
        let html = format!("<p><img alt=\":party:\" class=\"emoji\" src=\"{emoji}\"></p>");
        let messages = &mut m.host.app_state.accounts[0].messages;
        if let Some(message) = messages.get_mut(MessageId(1)) {
            message.body = Arc::new(zrender::parse_zulip_html(&html, &realm));
        }
        m.host.media.cache_put(&a, &emoji, PNG)?;
        m.host.view.sync_from_app_state(&m.host.app_state);
        m.host.media.mark_dirty();
        assert!(m.shows(&emoji));
        Ok((m, emoji))
    }

    /// Rune decodes on another thread. An emoji whose picture went with its view came back a frame
    /// after the view did, and that frame drew `:party:`.
    #[test]
    fn emoji_seen_before_are_back_in_the_poll_that_switches()
    -> Result<(), Box<dyn std::error::Error>> {
        let (mut m, emoji) = emoji_host()?;
        let (a, b) = (m.a.clone(), m.b.clone());
        for _ in 0..20 {
            m.select(&b);
            assert!(m.host.view.media.is_empty(), "nothing of the other Account");
            m.select(&a);
            assert!(m.host.view.media.contains(&emoji));
        }
        Ok(())
    }

    #[test]
    fn decoded_images_never_cross_an_account_switch() -> Result<(), Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        let (a, b) = (m.a.clone(), m.b.clone());
        let (upload, foreign) = (m.upload.clone(), m.foreign.clone());
        // Account A may show the foreign image; to Account B it is only a URL in a message.
        m.host.media.cache_put(&a, &foreign, PNG)?;
        m.host.media.mark_dirty();
        assert!(m.shows(&foreign));
        // Still decoding when the switch happens.
        m.host.decode_media(&a, upload.clone(), PNG.to_vec(), false);
        assert_eq!(m.host.media.pending_count(), 1);

        m.select(&b);
        assert!(m.host.view.media.is_empty());
        assert_eq!(m.host.media.pending_count(), 0, "the decode is dropped");
        // A download Account A started finishes after the switch.
        let signal = SyncSignal::MediaFetched {
            url: upload.clone(),
            result: Ok(PNG.to_vec()),
        };
        m.host.on_signal(a.clone(), signal);
        for _ in 0..50 {
            m.host.poll_once();
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(m.host.view.referenced_media_urls().contains(&foreign));
        assert!(m.host.view.media.is_empty());

        // Account A gets both back from its disk cache.
        m.select(&a);
        assert!(m.shows(&foreign) && m.shows(&upload));
        Ok(())
    }

    #[test]
    fn media_cached_event_loads_image_for_active_account_only()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        let (a, b, upload) = (m.a.clone(), m.b.clone(), m.upload.clone());
        m.host.poll_once();
        m.host.media.clear_dirty();
        m.host.media.cache_put(&a, &upload, PNG)?;

        assert!(!m.host.handle_event(HostEvent::MediaCached { account: b }));
        assert!(!m.host.media.is_dirty());
        assert!(!m.host.view.media.contains(&upload));

        assert!(!m.host.handle_event(HostEvent::MediaCached { account: a }));
        assert!(m.host.media.is_dirty());
        assert!(m.shows(&upload));
        Ok(())
    }

    /// A BMP over two megapixels, all of it `shade`.
    fn large_bmp(shade: u8) -> Vec<u8> {
        bmp(shade, 1500, 1400)
    }

    /// A BMP of `width`, a multiple of 4, by `height` pixels.
    fn bmp(shade: u8, width: u32, height: u32) -> Vec<u8> {
        let pixels = width * height * 3;
        let mut out = b"BM".to_vec();
        out.extend((54 + pixels).to_le_bytes());
        out.extend([0, 0, 0, 0, 54, 0, 0, 0, 40, 0, 0, 0]);
        out.extend(width.to_le_bytes());
        out.extend(height.to_le_bytes());
        out.extend([1, 0, 24, 0]);
        out.extend([0; 24]);
        out.resize(54 + pixels as usize, shade);
        out
    }

    /// Polls until every one of `urls` is decoded, and checks that large images are decoded one
    /// at a time meanwhile.
    fn decode_all(m: &mut MediaHost, urls: &[String]) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !urls.iter().all(|u| m.host.view.media.contains(u)) {
            assert!(Instant::now() < deadline, "not every image was decoded");
            m.host.poll_once();
            let large = m.host.media.pending_large_count();
            assert!(large <= 1, "{large} large images at once");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(m.host.media.pending_count(), 0);
        assert_eq!(m.host.media.deferred_count(), 0);
    }

    #[test]
    fn large_images_are_decoded_one_at_a_time() -> Result<(), Box<dyn std::error::Error>> {
        let urls: Vec<String> = (0..4)
            .map(|n| format!("https://chat.zune.test/user_uploads/2/{n}.bmp"))
            .collect();
        for on_disk in [true, false] {
            let mut m = media_host()?;
            let (a, b, upload) = (m.a.clone(), m.b.clone(), m.upload.clone());
            for (shade, url) in (10..).zip(&urls) {
                if on_disk {
                    m.host.media.cache_put(&a, url, &large_bmp(shade))?;
                }
                // Twice, and only one of them counts.
                for _ in 0..2 {
                    if !m.host.media.has_pending_url(url) {
                        m.host
                            .decode_media(&a, url.clone(), large_bmp(shade), on_disk);
                    }
                }
            }
            // A small image does not wait.
            m.host.decode_media(&a, upload.clone(), PNG.to_vec(), false);
            assert_eq!(m.host.media.pending_large_flags(), [true, false]);
            let expected: Vec<_> = urls[1..].iter().map(|u| (u.as_str(), !on_disk)).collect();
            assert_eq!(m.host.media.deferred_summary(), expected);
            decode_all(&mut m, &[urls.clone(), vec![upload]].concat());

            // Neither a switch nor a removal starts a second one next to one that is running, and
            // both drop those that wait.
            for remove in [false, true] {
                m.host.view.media.clear();
                // The first one takes far longer to decode than a poll takes to run.
                let slow = bmp(20 + u8::from(remove), 6000, 6000);
                m.host.decode_media(&a, urls[0].clone(), slow, false);
                for (shade, url) in (30..).zip(&urls[1..]) {
                    m.host
                        .decode_media(&a, url.clone(), large_bmp(shade), false);
                }
                assert_eq!(m.host.media.deferred_count(), 3);
                m.host.view.push_action(if remove {
                    UiAction::RemoveAccount(a.clone())
                } else {
                    UiAction::SelectAccount(b.clone())
                });
                m.host.poll_once();
                assert_eq!(m.host.app_state.active_account.as_ref(), Some(&b));
                assert_eq!(m.host.media.deferred_count(), 0);
                let decoding = m.host.media.pending_count();
                assert!(
                    decoding == 1 || m.host.media.first_pending_is_ready(),
                    "it was forgotten"
                );
                m.host
                    .decode_media(&b, urls[0].clone(), large_bmp(40), false);
                assert!(m.host.media.pending_large_count() <= 1);
                assert_eq!(m.host.media.deferred_count(), decoding);
                decode_all(&mut m, &urls[..1]);
                assert_eq!(m.host.view.media.len(), 1, "only the image of the new one");
                if !remove {
                    m.select(&a);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn decode_media_for_slot_bounds_avatar_and_emoji_pixels()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        let a = m.a.clone();
        let big = bmp(42, 400, 400);
        for (url, slot, max_px) in [
            (
                "https://chat.zune.test/avatar.bmp",
                zui::MediaSlot::Avatar,
                144u32,
            ),
            (
                "https://chat.zune.test/emoji.bmp",
                zui::MediaSlot::Emoji,
                40u32,
            ),
        ] {
            m.host
                .decode_media_for_slot(&a, url.to_owned(), slot, big.clone(), false);
            let deadline = Instant::now() + Duration::from_secs(30);
            while !m.host.view.media.contains(url) {
                assert!(Instant::now() < deadline, "{url} did not decode");
                m.host.poll_once();
                std::thread::sleep(Duration::from_millis(1));
            }
            let Some(pixels) = m.host.view.media.pixels(url) else {
                return Err("decoded image missing".into());
            };
            let size = pixels.size();
            assert!(
                size.0 <= max_px && size.1 <= max_px,
                "{slot:?} decoded to {size:?}, expected <= {max_px}"
            );
        }
        Ok(())
    }

    #[test]
    fn the_emoji_picker_requests_only_the_images_it_lists() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut m = media_host()?;
        let a = m.a.clone();
        let emoji = |id: &str, name: &str, source_url: &str| zmodel::CustomEmoji {
            id: id.to_owned(),
            name: name.to_owned(),
            source_url: source_url.to_owned(),
            deactivated: false,
        };
        let parrot = format!("{}user_avatars/2/emoji/images/1.png", m.realm);
        let cdn = "https://cdn.zune.test/emoji/2.png".to_owned();
        if let Some(acct) = m.host.app_state.account_mut(&a) {
            acct.set_custom_emoji(vec![
                emoji("1", "parrot", "/user_avatars/2/emoji/images/1.png"),
                emoji("2", "mate", &cdn),
            ]);
        }
        m.supervise(&a)?;
        m.host.view.sync_from_app_state(&m.host.app_state);
        m.host.poll_once();
        let wanted = |m: &mut MediaHost| -> Vec<bool> {
            vec![
                m.host.media.is_inflight(&a, &parrot),
                m.host.media.is_inflight(&a, &cdn),
            ]
        };
        assert_eq!(wanted(&mut m), [false, false], "the picker is closed");

        m.host
            .view
            .open_emoji_picker(zui::EmojiPickerTarget::Composer);
        if let Some(picker) = &mut m.host.view.emoji_picker {
            picker.search.replace_text("parrot");
        }
        m.host.poll_once();
        assert_eq!(wanted(&mut m), [true, false], "only the match");
        if let Some(picker) = &mut m.host.view.emoji_picker {
            picker.search.replace_text("");
        }
        m.host.poll_once();
        assert_eq!(wanted(&mut m), [true, true]);
        Ok(())
    }

    #[test]
    fn dropped_fetches_do_not_stay_in_flight() -> Result<(), Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        let (a, upload) = (m.a.clone(), m.upload.clone());
        m.supervise(&a)?;
        // A stopped supervisor refuses the command.
        let stopped = |m: &mut MediaHost| {
            m.res(&a)
                .supervisor
                .as_ref()
                .is_some_and(|s| !s.send(SyncCommand::Shutdown))
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while !stopped(&mut m) {
            assert!(Instant::now() < deadline, "the supervisor did not stop");
            std::thread::sleep(Duration::from_millis(5));
        }
        m.host.media.mark_dirty();
        m.host.poll_once();
        assert!(m.host.media.inflight_urls(&a).is_empty());

        // The next supervisor gets the request.
        m.supervise(&a)?;
        m.host.media.mark_dirty();
        m.host.poll_once();
        assert!(m.host.media.is_inflight(&a, &upload));

        // Replacing a supervisor, or losing its event queue, drops its fetches silently.
        m.supervise(&a)?;
        assert!(m.host.media.inflight_urls(&a).is_empty());
        m.host.media.insert_inflight_for_test(&a, upload);
        m.host.on_signal(a.clone(), SyncSignal::QueueExpired);
        assert!(m.host.media.inflight_urls(&a).is_empty());
        Ok(())
    }

    #[test]
    fn handle_event_skips_full_projection_for_media_and_unchanged_presence()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        let a = m.a.clone();
        let b = m.b.clone();
        let media_event = HostEvent::Sync(
            a.clone(),
            Box::new(SyncSignal::MediaFetched {
                url: m.upload.clone(),
                result: Ok(PNG.to_vec()),
            }),
        );
        assert!(!m.host.handle_event(media_event));

        let response = zapi::UpdatePresenceResponse {
            presences: BTreeMap::from([(
                "11".to_owned(),
                zapi::UserPresenceDto {
                    active_timestamp: Some(1_700_000_000),
                    idle_timestamp: None,
                },
            )]),
            presence_last_update_id: Some(1),
            server_timestamp: Some(1_700_000_000.0),
        };
        let first = HostEvent::Sync(
            a.clone(),
            Box::new(SyncSignal::PresenceUpdated {
                response: response.clone(),
            }),
        );
        assert!(m.host.handle_event(first));
        let unchanged = HostEvent::Sync(
            a.clone(),
            Box::new(SyncSignal::PresenceUpdated {
                response: response.clone(),
            }),
        );
        assert!(!m.host.handle_event(unchanged));
        let inactive = HostEvent::Sync(b, Box::new(SyncSignal::PresenceUpdated { response }));
        assert!(!m.host.handle_event(inactive));
        Ok(())
    }

    #[test]
    fn external_media_is_skipped_until_realm_emoji_updates()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        let a = m.a.clone();
        let foreign = m.foreign.clone();
        m.host.request_media();
        assert_eq!(
            m.host.view.media_placeholder(&foreign),
            Some(MediaPlaceholder::External)
        );
        let version = m.host.view.messages_version;
        // Repeated request_media skips the already-marked External URL.
        m.host.request_media();
        assert_eq!(m.host.view.messages_version, version);
        assert_eq!(
            m.host.view.media_placeholder(&foreign),
            Some(MediaPlaceholder::External)
        );
        // A RealmEmoji event clears External placeholders so newly added emoji are re-checked.
        let mut fields = serde_json::Map::new();
        fields.insert("realm_emoji".to_owned(), serde_json::json!({}));
        let envelope = ZulipEventEnvelope {
            id: 1,
            event: ZulipEvent::RealmEmoji(zapi::RawEvent {
                op: Some("update".to_owned()),
                fields,
            }),
        };
        m.host.on_event(a, envelope);
        assert_eq!(m.host.view.media_placeholder(&foreign), None);
        assert!(m.host.view.messages_version > version);
        Ok(())
    }

    #[test]
    fn poll_once_reports_change_when_org_icon_fetch_removes_existing_logo()
    -> Result<(), Box<dyn std::error::Error>> {
        for oversized in [false, true] {
            let mut m = media_host()?;
            let a = m.a.clone();
            m.supervise(&a)?;
            let url = m.realm.join("/user_avatars/2/realm/icon.png")?.to_string();
            let dummy = rune::Pixels::from_rgba(1, 1, vec![0, 0, 0, 255]);
            m.host.view.shared.org_icons.insert(a.clone(), dummy);
            if let Some(acct) = m.host.app_state.account_mut(&a) {
                acct.realm_icon_url = Some(url.clone());
            }
            m.host.request_org_icons();
            assert!(m.host.media.is_org_icon_requested(&a, &url));
            let result = if oversized {
                Ok(large_bmp(1))
            } else {
                Err(zsync::MediaFetchError {
                    kind: zsync::MediaFetchErrorKind::Permanent,
                    message: "HTTP 404".to_owned(),
                })
            };
            m.host.events_tx.send(HostEvent::Sync(
                a.clone(),
                Box::new(SyncSignal::MediaFetched { url, result }),
            ))?;
            assert!(m.host.poll_once());
            assert!(!m.host.view.shared.org_icons.contains_key(&a));
        }
        Ok(())
    }

    #[test]
    fn inactive_account_metadata_updates_reproject_all_org_search()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        let a = m.a.clone();
        let b = m.b.clone();
        let conv = ConversationKey::channel_topic(ChannelId(77), "ops");
        let hit_msg = MessageView {
            id: MessageId(42),
            sender_id: UserId(99),
            sender_name: "Old Name".to_owned(),
            timestamp: 1_797_758_200,
            conversation: conv.clone(),
            body: Arc::new(zrender::parse_zulip_html("<p>needle</p>", m.realm.as_str())),
            flags: vec!["read".to_owned()],
            widget: None,
            last_edit_timestamp: None,
            reactions: Vec::new(),
            submessages: Vec::new(),
        };
        if let Some(acct) = m.host.app_state.account_mut(&a) {
            acct.set_active_view(Some(ActiveView::AllOrganizationsSearch {
                query: "needle".to_owned(),
            }));
            acct.all_org_hits = vec![zmodel::CrossOrgHit {
                account_id: b.clone(),
                message: hit_msg,
            }];
        }
        m.host.view.sync_from_app_state(&m.host.app_state);
        assert!(
            !m.host.view.conversation.messages[0]
                .conversation_label
                .contains("#renamed-ops")
        );

        let dto = zapi::MessageDto {
            id: 42,
            sender_id: 99,
            sender_full_name: "New Name".to_owned(),
            sender_email: "new@example.test".to_owned(),
            timestamp: 1_797_758_200,
            content: "<p>needle</p>".to_owned(),
            message_type: "stream".to_owned(),
            display_recipient: zapi::DisplayRecipient::Channel("renamed-ops".to_owned()),
            stream_id: Some(77),
            subject: "ops".to_owned(),
            flags: vec!["read".to_owned()],
            last_edit_timestamp: None,
            reactions: Vec::new(),
            submessages: Vec::new(),
            avatar_url: None,
        };
        m.host.events_tx.send(HostEvent::Sync(
            b,
            Box::new(SyncSignal::Response(AccountResponse::HistoryLoaded {
                conversation: conv,
                before_id: None,
                messages: vec![dto],
                found_oldest: true,
                found_newest: true,
            })),
        ))?;
        assert!(m.host.poll_once());
        assert!(
            m.host.view.conversation.messages[0]
                .conversation_label
                .contains("#renamed-ops")
        );
        Ok(())
    }

    /// The [`SyncCommand::ReportActivity`] handed to supervisors so far.
    fn activity_reports(host: &AppHost) -> usize {
        let commands = host.vault.sent_commands.iter();
        commands
            .filter(|c| matches!(c, SyncCommand::ReportActivity))
            .count()
    }

    #[test]
    fn activity_is_reported_with_focus_and_twice_a_minute_at_most()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        let (a, b) = (m.a.clone(), m.b.clone());
        m.connect(&a)?;
        m.connect(&b)?;
        let act = |m: &mut MediaHost| {
            let action = UiAction::OpenView(ActiveView::Unread);
            m.host.view.push_action(action);
            m.host.poll_once();
        };
        act(&mut m);
        assert_eq!(activity_reports(&m.host), 0, "without focus");

        m.host.set_window_focused(true);
        m.host.poll_once();
        assert_eq!(activity_reports(&m.host), 0, "without input");
        act(&mut m);
        assert_eq!(activity_reports(&m.host), 1);
        act(&mut m);
        assert_eq!(activity_reports(&m.host), 1, "too soon");

        let forget = |m: &mut MediaHost, id: &AccountId| {
            m.res(id).activity_reported = Instant::now().checked_sub(ACTIVITY_REPORT_INTERVAL);
        };
        forget(&mut m, &a);
        m.host.poll_once();
        assert_eq!(activity_reports(&m.host), 1, "without new input");
        // Text in the search fields comes with no action.
        m.host.view.search.replace_text("walrus");
        m.host.poll_once();
        assert_eq!(activity_reports(&m.host), 2);
        forget(&mut m, &a);
        m.host.view.dm_inbox_search.replace_text("cordelia");
        m.host.poll_once();
        assert_eq!(activity_reports(&m.host), 3);

        // Each Organization hears of it on its own.
        m.select(&b);
        act(&mut m);
        assert_eq!(activity_reports(&m.host), 4);
        Ok(())
    }

    #[test]
    fn a_change_in_the_inbox_requests_images_again() {
        let (mut host, _) = typing_host();
        let id = host.app_state.accounts[0].id.clone();
        host.app_state.active_account = Some(id);
        host.poll_once();
        assert!(host.view.pending_intents().is_empty() && !host.media.is_dirty());
        host.view.dm_inbox_unread_only = true;
        host.view.collect_pending_ui_intents();
        assert!(
            host.view
                .pending_intents()
                .contains(&HostIntent::MediaDirty)
        );
        assert!(
            host.view
                .pending_intents()
                .contains(&HostIntent::UserActivity)
        );
        host.poll_once();
        assert!(host.view.pending_intents().is_empty() && !host.media.is_dirty());
    }

    /// Two people, seen `ago` seconds before the server time 1,800,000,000.
    fn presences(host: &mut AppHost, id: &AccountId, server_timestamp: Option<f64>, ago: i64) {
        let seen = zapi::UserPresenceDto {
            active_timestamp: Some(1_800_000_000 - ago),
            idle_timestamp: Some(1_800_000_000 - ago),
        };
        let keys = ["11", "cordelia@zune.test", "-3"];
        let presences = keys.map(|k| (k.to_owned(), seen)).into_iter().collect();
        let response = zapi::UpdatePresenceResponse {
            presences,
            presence_last_update_id: Some(1),
            server_timestamp,
        };
        host.on_signal(id.clone(), SyncSignal::PresenceUpdated { response });
    }

    #[test]
    fn presence_reports_are_read_by_user_id() {
        let (mut host, _) = typing_host();
        let id = host.app_state.accounts[0].id.clone();
        host.app_state.accounts[0].connection = ConnectionState::Connected;
        let status = |host: &AppHost| {
            let acct = &host.app_state.accounts[0];
            acct.presence_status(UserId(11), host.app_state.now_ms)
        };
        // Without the server's time nobody can tell how old the report is.
        presences(&mut host, &id, None, 5);
        assert_eq!(host.app_state.accounts[0].presence.len(), 1);
        assert_eq!(status(&host), zmodel::PresenceStatus::Offline);
        presences(&mut host, &id, Some(1_800_000_000.25), 5);
        assert_eq!(host.app_state.accounts[0].presence.len(), 1);
        assert_eq!(status(&host), zmodel::PresenceStatus::Online);
    }

    #[test]
    fn the_presence_timer_runs_while_connected_and_redraws_only_changes() {
        let (mut host, wakes) = typing_host();
        let id = host.app_state.accounts[0].id.clone();
        host.app_state.active_account = Some(id.clone());
        host.app_state.accounts[0].users.insert(
            UserId(11),
            zmodel::UserSummary {
                id: UserId(11),
                full_name: "Cordelia".to_owned(),
                is_bot: false,
                is_active: true,
                avatar_url: None,
            },
        );
        host.presence_check_interval = Duration::from_millis(100);
        host.poll_once();
        assert!(host.presence_wakeup.scheduled.is_none(), "offline");

        host.app_state.accounts[0].connection = ConnectionState::Connected;
        host.app_state.accounts[0].presence_disabled = true;
        host.poll_once();
        assert!(host.presence_wakeup.scheduled.is_none(), "presence is off");

        // Fresh for as long as the model clock stands before the threshold.
        host.app_state.accounts[0].presence_disabled = false;
        presences(&mut host, &id, Some(1_800_000_000.0), 0);
        host.view.sync_from_app_state(&host.app_state);
        let shown = |host: &AppHost| {
            let mut people = host.view.sidebar.people.iter();
            people.find(|p| p.id == UserId(11)).map(|p| p.presence)
        };
        assert_eq!(shown(&host), Some(zmodel::PresenceStatus::Online));
        host.poll_once();
        let first = host.presence_wakeup.scheduled.as_ref().map(|w| w.0);
        assert!(first.is_some());
        host.poll_once();
        assert_eq!(host.presence_wakeup.scheduled.as_ref().map(|w| w.0), first);
        assert_eq!(wakes.load(Ordering::SeqCst), 0);

        // Nobody changed: one wakeup, and nothing to draw.
        std::thread::sleep(Duration::from_millis(250));
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
        assert!(!host.poll_once());
        assert_ne!(
            host.presence_wakeup.scheduled.as_ref().map(|w| w.0),
            first,
            "again"
        );

        // The report is old by the next one.
        let threshold = host.app_state.accounts[0].presence_offline_threshold_secs * 1000;
        host.app_state.now_ms += threshold + 2_000;
        assert!(!host.poll_once(), "not due yet");
        assert_eq!(shown(&host), Some(zmodel::PresenceStatus::Online));
        std::thread::sleep(Duration::from_millis(250));
        assert!(host.poll_once());
        assert_eq!(shown(&host), Some(zmodel::PresenceStatus::Offline));

        assert!(host.presence_wakeup.scheduled.is_some());
        host.app_state.accounts[0].connection = ConnectionState::Connecting;
        host.poll_once();
        assert!(host.presence_wakeup.scheduled.is_none(), "disconnected");
        host.app_state.accounts[0].connection = ConnectionState::Connected;
        host.poll_once();
        assert!(host.presence_wakeup.scheduled.is_some());
        host.shutdown();
        assert!(host.presence_wakeup.scheduled.is_none());
    }

    #[test]
    fn the_inbox_ages_its_times_while_offline() {
        let (mut host, wakes) = typing_host();
        host.app_state.active_account = Some(host.app_state.accounts[0].id.clone());
        host.presence_check_interval = Duration::from_millis(100);
        host.poll_once();
        assert!(
            host.presence_wakeup.scheduled.is_none(),
            "offline, and no Inbox"
        );

        let open = |host: &mut AppHost, view: ActiveView| {
            host.view.push_action(UiAction::OpenView(view));
            host.poll_once();
        };
        open(&mut host, ActiveView::Inbox { selected: None });
        assert!(host.presence_wakeup.scheduled.is_some());
        assert!(!host.poll_once(), "not due yet");
        std::thread::sleep(Duration::from_millis(250));
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
        assert!(host.poll_once(), "drawn again");
        assert!(host.presence_wakeup.scheduled.is_some());

        open(&mut host, ActiveView::Starred);
        assert!(
            host.presence_wakeup.scheduled.is_none(),
            "the Inbox is closed"
        );
        open(&mut host, ActiveView::Inbox { selected: None });
        host.shutdown();
        assert!(host.presence_wakeup.scheduled.is_none());
    }

    #[test]
    fn a_waiting_logo_is_asked_for_again_without_a_new_connection()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        assert_eq!(
            m.host.media.org_icon_retry_delay(),
            Duration::from_secs(300)
        );
        let a = m.a.clone();
        m.supervise(&a)?;
        let url = m.realm.join("/user_avatars/2/realm/icon.png")?.to_string();
        if let Some(acct) = m
            .host
            .app_state
            .accounts
            .iter_mut()
            .find(|acct| acct.id == a)
        {
            acct.realm_icon_url = Some(url.clone());
        }
        let asked = |host: &AppHost| {
            let logo =
                |c: &&SyncCommand| matches!(c, SyncCommand::FetchMedia { url: u } if *u == url);
            host.vault.sent_commands.iter().filter(logo).count()
        };
        m.host.request_org_icons();
        assert_eq!(asked(&m.host), 1);
        m.host.media.org_icon_failed(
            &a,
            zsync::MediaFetchErrorKind::Transient,
            &mut m.host.view.shared.org_icons,
        );
        m.host.media.mark_dirty();
        m.host.poll_once();
        assert_eq!(asked(&m.host), 1, "too soon");

        m.host
            .media
            .set_org_icon_retry_delay(Duration::from_millis(50));
        std::thread::sleep(Duration::from_millis(60));
        m.host.poll_once();
        assert_eq!(asked(&m.host), 2);
        m.host.poll_once();
        assert_eq!(asked(&m.host), 2, "once");

        m.host.media.org_icon_failed(
            &a,
            zsync::MediaFetchErrorKind::Permanent,
            &mut m.host.view.shared.org_icons,
        );
        std::thread::sleep(Duration::from_millis(60));
        m.host.poll_once();
        assert_eq!(asked(&m.host), 2, "refused for good");
        Ok(())
    }

    #[test]
    fn a_page_of_recent_dms_that_cannot_load_is_given_up_quietly()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        let a = m.a.clone();
        let fetch = |account: &AccountId| Effect::Request {
            account: account.clone(),
            request: AccountRequest::FetchRecentDms {
                query: zapi::GetMessagesQuery::newest(vec![zapi::NarrowTerm::is("dm")], 10),
            },
        };
        let asked = |commands: &[SyncCommand]| {
            let recent = |c: &&SyncCommand| {
                matches!(
                    c,
                    SyncCommand::Request(AccountRequest::FetchRecentDms { .. })
                )
            };
            commands.iter().filter(recent).count()
        };
        m.host.run_effects(vec![fetch(&a)]);
        assert_eq!(asked(&m.host.vault.dropped_commands), 1);
        m.supervise(&a)?;
        m.host.run_effects(vec![fetch(&a)]);
        assert_eq!(asked(&m.host.vault.sent_commands), 1);
        let error = "HTTP 503".to_owned();
        m.host.on_signal(
            a.clone(),
            SyncSignal::Response(AccountResponse::RecentDmsFailed { error }),
        );
        let acct = m.host.app_state.account(&a).ok_or("no Account")?;
        assert_eq!(acct.write_error, None);
        assert!(acct.dm_conversations.is_empty());
        Ok(())
    }

    #[test]
    fn signing_in_again_keeps_a_logo_the_server_did_not_name()
    -> Result<(), Box<dyn std::error::Error>> {
        const ICON: &str = "/user_avatars/2/realm/icon.png";
        let mut m = media_host()?;
        let a = m.a.clone();
        let data_dir = m
            .host
            .vault
            .data_dir()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let mut index = AccountIndex::load(&data_dir)?;
        index.upsert(AccountIndexEntry {
            realm_icon_url: Some(ICON.to_owned()),
            ..index_entry(&a, m.realm.as_str())
        })?;
        index.save()?;
        let mut sign_in = |icon: &str| -> Result<_, Box<dyn std::error::Error>> {
            let register = format!(
                r#"{{"result":"success","msg":"","queue_id":"q","last_event_id":-1,
                "zulip_feature_level":400,"user_id":1{icon}}}"#
            );
            m.host.finish_login(LoginSuccess {
                entry: index_entry(&a, m.realm.as_str()),
                register: serde_json::from_str(&register)?,
                client: AccountClient::zulip(ZulipClient::new(Credentials {
                    realm_url: m.realm.clone(),
                    username: "media@zune.test".to_owned(),
                    api_key: SecretString::new("M5mediaKEYq1w2e3r4t5y6u7i8o9p0ZX".to_owned()),
                })?),
                key_guard: m.host.vault.key_writes().try_lock_owned()?,
            });
            assert_eq!(m.host.view.login.error, None);
            let acct = m.host.app_state.account(&a).ok_or("no Account")?;
            let saved = AccountIndex::load(&data_dir)?;
            let mut saved = saved.entries().iter().filter(|e| e.account_id == a);
            let saved = saved.next().and_then(|e| e.realm_icon_url.clone());
            assert_eq!(acct.realm_icon_url, saved);
            Ok(saved)
        };
        assert_eq!(sign_in("")?.as_deref(), Some(ICON));
        let named = r#","realm_icon_url":"/user_avatars/2/new.png","realm_icon_source":"U""#;
        assert_eq!(sign_in(named)?.as_deref(), Some("/user_avatars/2/new.png"));
        let generated = r#","realm_icon_source":"G""#;
        assert_eq!(sign_in(generated)?, None);
        Ok(())
    }

    #[test]
    fn tray_badge_follows_the_model() {
        let tray = MemoryTrayController::new();
        let mut host = AppHost::empty(None, Arc::new(MemorySecretStore::new()))
            .with_tray(Box::new(tray.clone()));
        host.run_effects(vec![
            Effect::SetTrayBadge { count: 3 },
            Effect::SetTrayBadge { count: 0 },
        ]);
        assert_eq!(tray.changes(), vec![3, 0]);
    }

    #[test]
    fn cached_rows_keep_edits_reactions_and_widgets() {
        let conv = ConversationKey::channel_topic(ChannelId(1), "t");
        let init = r#"{"widget_type":"poll","extra_data":{"question":"Q","options":["A","B"]}}"#;
        let vote = r#"{"type":"vote","key":"canned,1","vote":1}"#;
        let sub = |id: u64, sender_id: u64, content: &str| StoredSubmessage {
            id,
            message_id: 7,
            sender_id,
            msg_type: "widget".to_owned(),
            content: content.to_owned(),
        };
        let row = StoredMessage {
            id: MessageId(7),
            conversation: conv,
            sender_id: UserId(2),
            sender_name: "Sender".to_owned(),
            timestamp: 1,
            content_html: "<p>hi</p>".to_owned(),
            plain_text: "hi".to_owned(),
            flags: vec!["starred".to_owned(), "read".to_owned(), "read".to_owned()],
            last_edit_timestamp: Some(5),
            reactions: vec![zmodel::ReactionView {
                emoji_name: "tada".to_owned(),
                emoji_code: "1f389".to_owned(),
                reaction_type: "unicode_emoji".to_owned(),
                user_ids: vec![UserId(3)],
            }],
            submessages: vec![sub(1, 2, init), sub(2, 3, vote)],
        };
        let view = stored_to_view(&row, "https://chat.zune.test/");
        assert_eq!(view.flags, vec!["read".to_owned(), "starred".to_owned()]);
        assert_eq!(view.last_edit_timestamp, Some(5));
        assert_eq!(view.reactions, row.reactions);
        assert_eq!(view.submessages.len(), 2);
        let Some(zmodel::WidgetView::Poll(poll)) = view.widget else {
            panic!("no poll replayed");
        };
        assert_eq!(poll.options[1].voter_ids, vec![UserId(3)]);
    }

    /// Presses everything in a result row but the badge, with both Accounts connected and message
    /// 7 in both. Commands go to the active Account, so one raised by the other's row would change
    /// a message nobody pressed.
    #[test]
    fn pressing_a_result_of_another_organization_sends_no_command()
    -> Result<(), Box<dyn std::error::Error>> {
        let init =
            r#"{"widget_type":"todo","extra_data":{"title":"T","tasks":[{"task":"A","desc":""}]}}"#;
        for (account, sends) in [("acct-b", false), ("acct-a", true)] {
            let mut m = media_host()?;
            let message = StoredMessage {
                id: MessageId(7),
                conversation: ConversationKey::channel_topic(ChannelId(5), "plans"),
                sender_id: UserId(1),
                sender_name: "Me".to_owned(),
                timestamp: 1_797_758_100,
                content_html: "<p>walrusword</p>".to_owned(),
                plain_text: "walrusword".to_owned(),
                flags: Vec::new(),
                last_edit_timestamp: None,
                reactions: vec![zmodel::ReactionView {
                    emoji_name: "tada".to_owned(),
                    emoji_code: "1f389".to_owned(),
                    reaction_type: "unicode_emoji".to_owned(),
                    user_ids: vec![UserId(3)],
                }],
                submessages: vec![StoredSubmessage {
                    id: 1,
                    message_id: 7,
                    sender_id: 1,
                    msg_type: "widget".to_owned(),
                    content: init.to_owned(),
                }],
            };
            for acct in &mut m.host.app_state.accounts {
                acct.connection = ConnectionState::Connected;
                acct.user_id = Some(UserId(1));
                acct.auto_mark_read = true;
                acct.unread
                    .add_channel_message(MessageId(7), ChannelId(5), "plans");
            }
            let id = AccountId(account.to_owned());
            m.res(&id).store.upsert_messages(&[message])?;
            m.host.set_seen_debounce(Duration::ZERO);
            let search = UiAction::SearchAllOrganizations("walrusword".to_owned());
            m.host.view.push_action(search);
            m.host.poll_once();
            assert_eq!(m.host.view.conversation.messages.len(), 1);
            let mut ui = rune::Runtime::new(
                m.host,
                crate::view,
                (1100.0, 760.0),
                rune::Env::new(true, 1.0),
            );
            let settle = |ui: &mut rune::Runtime<AppHost>| {
                for _ in 0..6 {
                    ui.update(|host, _tx| {
                        host.set_window_focused(true);
                        host.poll_once();
                    });
                    ui.settle_all();
                    ui.frame(1.0 / 60.0);
                }
            };
            settle(&mut ui);
            let spots: Vec<(f32, f32)> = ui
                .elements()
                .into_iter()
                .filter(|e| !e.exiting && e.path.contains("message-rows/m7"))
                .filter(|e| !e.path.contains("conversation-badge"))
                .map(|e| (e.rect[0] + e.rect[2] / 2.0, e.rect[1] + e.rect[3] / 2.0))
                .collect();
            assert!(spots.len() > 10, "{account}: {}", spots.len());
            for (x, y) in spots {
                ui.pointer_move(x, y);
                ui.pointer_down(x, y);
                ui.pointer_up(x, y);
                settle(&mut ui);
            }
            let host = &ui.state;
            assert_eq!(host.app_state.active_account.as_ref(), Some(&m.a));
            // The search itself asks both servers.
            let search = |c: &&SyncCommand| {
                matches!(
                    c,
                    SyncCommand::Request(AccountRequest::FetchAllOrgSearch { .. })
                )
            };
            let dropped = host.vault.dropped_commands.iter();
            assert_eq!(dropped.clone().filter(search).count(), 2);
            let commands: Vec<_> = dropped.filter(|c| !search(c)).collect();
            if sends {
                // The presses and the window's focus do reach the active Account's own message.
                let marks = |name: &str| {
                    let mark = |c: &&SyncCommand| {
                        matches!(
                            c,
                            SyncCommand::Request(AccountRequest::MarkFlags { flag, .. })
                                if flag == name
                        )
                    };
                    commands.iter().any(mark)
                };
                assert!(marks("read") && marks("starred"));
            } else {
                assert!(commands.is_empty(), "{} commands", commands.len());
                for acct in &host.app_state.accounts {
                    assert!(acct.unread.is_unread(MessageId(7)), "{}", acct.id);
                    assert_eq!(acct.write_error, None, "{}", acct.id);
                    assert!(acct.starred_ids.is_empty() && acct.editing.is_none());
                }
            }
            assert!(sends || host.view.confirm_delete.is_none());
        }
        Ok(())
    }

    /// A message of the Topic "plans" that a search for "walrusword" finds.
    fn walrus(id: u64) -> StoredMessage {
        StoredMessage {
            id: MessageId(id),
            conversation: ConversationKey::channel_topic(ChannelId(5), "plans"),
            sender_id: UserId(2),
            sender_name: "Old Name".to_owned(),
            timestamp: 1_797_758_100,
            content_html: "<p>walrusword</p>".to_owned(),
            plain_text: "walrusword".to_owned(),
            flags: vec!["read".to_owned()],
            last_edit_timestamp: None,
            reactions: Vec::new(),
            submessages: Vec::new(),
        }
    }

    /// Both Accounts of [`media_host`] with [`walrus`] 7 in the cache, showing a search of both.
    fn walrus_host() -> Result<MediaHost, Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        let (a, b) = (m.a.clone(), m.b.clone());
        for id in [&b, &a] {
            m.res(id).store.upsert_messages(&[walrus(7)])?;
        }
        for id in [&b, &a] {
            let search = UiAction::SearchAllOrganizations("walrusword".to_owned());
            m.host.view.push_action(UiAction::SelectAccount(id.clone()));
            m.host.view.push_action(search);
            m.host.poll_once();
        }
        Ok(m)
    }

    #[test]
    fn a_burst_of_events_searches_the_caches_once() -> Result<(), Box<dyn std::error::Error>> {
        const EVENTS: u64 = 50;
        let mut m = walrus_host()?;
        assert_eq!(m.host.view.conversation.messages.len(), 2);
        let before = m.host.all_org_searches;
        let event = |body: serde_json::Value| -> Result<HostEvent, serde_json::Error> {
            let envelope = serde_json::from_value(body)?;
            Ok(HostEvent::Sync(
                m.b.clone(),
                Box::new(SyncSignal::Event(envelope)),
            ))
        };
        for i in 0..EVENTS {
            m.host.events_tx.send(event(serde_json::json!({
                "id": i, "type": "reaction", "op": "add", "message_id": 7, "user_id": 100 + i,
                "emoji_name": "tada", "emoji_code": "1f389", "reaction_type": "unicode_emoji"
            }))?)?;
        }
        m.host.events_tx.send(event(serde_json::json!({
            "id": EVENTS, "type": "update_message", "message_id": 7, "message_ids": [7],
            "rendering_only": false, "stream_id": 5, "edit_timestamp": 1_797_758_200,
            "rendered_content": "<p>walrusword again</p>"
        }))?)?;
        assert!(m.host.poll_once());
        assert_eq!(m.host.all_org_searches, before + 1);

        // The one search saw every event, and the same poll projected it.
        let rows = &m.host.view.conversation.messages;
        let row = |foreign: bool| rows.iter().find(|r| r.is_foreign() == foreign);
        let (Some(theirs), Some(ours)) = (row(true), row(false)) else {
            panic!("{} rows", rows.len());
        };
        assert_eq!(theirs.reactions[0].count, EVENTS as usize);
        assert_eq!(theirs.body.plain_text().trim(), "walrusword again");
        assert!(ours.reactions.is_empty());
        assert!(m.host.pending_all_org_searches.is_empty() && !m.host.in_poll);

        // The search in the other Account waits until it is on screen.
        m.select(&m.b.clone());
        assert_eq!(m.host.all_org_searches, before + 2);
        assert_eq!(m.host.view.conversation.messages.len(), 2);
        m.host.poll_once();
        assert_eq!(m.host.all_org_searches, before + 2);
        Ok(())
    }

    /// Opens the window of the Account `id` as [`AppHost::request_window`] and Rune do.
    fn open_window(host: &mut AppHost, id: &AccountId) -> String {
        host.view
            .push_intent(zui::HostIntent::OpenOrgWindow(id.clone()));
        assert!(host.poll_once());
        let key = window_key(id);
        let requests = host.take_window_requests();
        assert!(
            matches!(&requests[..], [WindowRequest::Open { key: k, .. }] if *k == key),
            "{requests:?}"
        );
        key
    }

    #[test]
    fn a_window_is_titled_after_its_organization() -> Result<(), Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        let (a, b) = (m.a.clone(), m.b.clone());
        let name = |m: &mut MediaHost, id: &AccountId, name: &str| {
            if let Some(acct) = m.host.app_state.account_mut(id) {
                acct.realm_name = name.to_owned();
            }
        };
        name(&mut m, &b, "Labs");
        m.host
            .view
            .push_intent(zui::HostIntent::OpenOrgWindow(b.clone()));
        m.host.poll_once();
        let open = WindowRequest::Open {
            key: window_key(&b),
            title: "Labs - Piluz".to_owned(),
        };
        assert_eq!(m.host.take_window_requests(), [open]);
        name(&mut m, &b, "Research");
        assert_eq!(
            m.host.take_new_title(),
            None,
            "the main window's title stays"
        );
        m.host.enter_window(Some(&window_key(&b)));
        let title = m.host.take_new_title();
        assert_eq!(title.as_deref(), Some("Research - Piluz"));
        assert_eq!(m.host.take_new_title(), None);
        m.host.leave_window();
        assert_eq!(m.host.app_state.active_account, Some(a));

        // Nothing opens for an Account that is not there.
        m.host.request_window(&AccountId("acct-gone".to_owned()));
        assert!(m.host.take_window_requests().is_empty());
        assert_eq!(m.host.secondary_windows.len(), 1);
        Ok(())
    }

    /// Rune can still run a turn of a window that the host has forgotten.
    #[test]
    fn a_window_the_host_forgot_does_not_reach_the_main_one()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        let (a, b) = (m.a.clone(), m.b.clone());
        m.host.set_window_focused(true);
        let key = open_window(&mut m.host, &b);
        m.host.remove_account(b);
        m.host.enter_window(Some(&key));
        assert_eq!(m.host.app_state.active_account, None);
        m.host.set_window_focused(false);
        m.host.view.push_action(UiAction::RemoveAccount(a));
        m.host.poll_once();
        m.host.window_closed(&key);
        m.host.leave_window();
        assert!(m.host.window_focused);
        assert_eq!(m.host.app_state.accounts.len(), 1);
        assert_eq!(m.host.app_state.active_account, Some(m.a.clone()));
        Ok(())
    }

    #[test]
    fn images_go_to_the_windows_of_their_account() -> Result<(), Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        let (a, b, upload) = (m.a.clone(), m.b.clone(), m.upload.clone());
        m.host.media.cache_put(&b, &upload, PNG)?;
        let key = open_window(&mut m.host, &b);
        let deadline = Instant::now() + Duration::from_secs(10);
        let in_second = |host: &mut AppHost| {
            host.in_window(Some(&key), |host| host.view.media.contains(&upload))
        };
        while !in_second(&mut m.host) && Instant::now() < deadline {
            m.host.poll_once();
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(in_second(&mut m.host));
        assert!(m.host.view.media.is_empty(), "the other Account's image");

        m.host.on_signal(
            a,
            SyncSignal::MediaFetched {
                url: upload.clone(),
                result: Ok(PNG.to_vec()),
            },
        );
        while !m.host.view.media.contains(&upload) && Instant::now() < deadline {
            m.host.poll_once();
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(m.host.view.media.contains(&upload));
        Ok(())
    }

    /// The model runs only the active Account's search again. A second window's is on screen too.
    #[test]
    fn a_search_in_a_second_window_follows_events() -> Result<(), Box<dyn std::error::Error>> {
        let mut m = walrus_host()?;
        let b = m.b.clone();
        let leave = UiAction::OpenView(ActiveView::Unread);
        m.host.view.push_action(leave);
        let key = open_window(&mut m.host, &b);
        let before = m.host.all_org_searches;
        let envelope = serde_json::from_value(serde_json::json!({
            "id": 1, "type": "reaction", "op": "add", "message_id": 7, "user_id": 100,
            "emoji_name": "tada", "emoji_code": "1f389", "reaction_type": "unicode_emoji"
        }))?;
        m.host.events_tx.send(HostEvent::Sync(
            m.a.clone(),
            Box::new(SyncSignal::Event(envelope)),
        ))?;
        assert!(m.host.poll_once());
        assert_eq!(m.host.all_org_searches, before + 1);
        let reactions = m.host.in_window(Some(&key), |host| {
            let rows = &host.view.conversation.messages;
            rows.iter().map(|r| r.reactions.len()).sum::<usize>()
        });
        assert_eq!(reactions, 1);
        m.host.poll_once();
        assert_eq!(m.host.all_org_searches, before + 1);
        Ok(())
    }

    #[test]
    fn shutdown_drops_what_every_window_has_seen() -> Result<(), Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        let key = open_window(&mut m.host, &m.b.clone());
        m.host.in_window(Some(&key), |host| {
            host.set_window_focused(true);
            host.view.pending_seen_messages.push(MessageId(1));
            host.on_seen_messages_queued();
            assert!(host.pending_seen.is_some());
        });
        assert!(m.host.pending_seen.is_none());
        m.host.shutdown();
        let seen = m
            .host
            .in_window(Some(&key), |host| host.pending_seen.is_some());
        assert!(!seen);
        // Rune closes the other windows after the host has stopped.
        m.host.window_closed(&key);
        assert!(m.host.secondary_windows.is_empty());
        Ok(())
    }

    #[test]
    fn a_search_left_in_the_same_poll_does_not_run() -> Result<(), Box<dyn std::error::Error>> {
        let mut m = walrus_host()?;
        let before = m.host.all_org_searches;
        let search = |q: &str| UiAction::SearchAllOrganizations(q.to_owned());
        m.host.view.push_action(search("first"));
        m.host.view.push_action(search("walrusword"));
        m.host.poll_once();
        assert_eq!(m.host.all_org_searches, before + 1, "only the newest query");
        assert_eq!(m.host.view.conversation.messages.len(), 2);

        m.host.view.push_action(search("first"));
        m.host
            .view
            .push_action(UiAction::OpenView(ActiveView::Unread));
        m.host.poll_once();
        assert_eq!(m.host.all_org_searches, before + 1);

        // Outside a poll nothing waits.
        m.host.reduce_and_run(ModelInput::Ui(search("walrusword")));
        assert_eq!(m.host.all_org_searches, before + 2);
        let hits = m.host.app_state.active().map(|a| a.all_org_hits.len());
        assert_eq!(hits, Some(2));
        Ok(())
    }

    #[test]
    fn a_cache_that_fails_a_search_is_reported() -> Result<(), Box<dyn std::error::Error>> {
        let mut m = walrus_host()?;
        let (hits, skipped) = m.host.search_all_orgs("walrusword", &[]);
        assert_eq!((hits.len(), skipped), (2, Vec::new()));
        // Not found by the query, but asked for by ID. Message 9 is in no cache.
        m.res(&m.b.clone()).store.upsert_messages(&[StoredMessage {
            plain_text: "otter".to_owned(),
            ..walrus(8)
        }])?;
        let reread = [8, 7, 9].map(|id| (m.b.clone(), MessageId(id)));
        let (hits, _) = m.host.search_all_orgs("walrusword", &reread);
        let found: Vec<_> = hits.iter().map(|h| (&h.account_id, h.message.id)).collect();
        assert_eq!(
            found,
            [
                (&m.b, MessageId(8)),
                (&m.b, MessageId(7)),
                (&m.a, MessageId(7))
            ]
        );
        // One that did not open.
        m.host.vault.remove_res(&m.b);
        let (hits, skipped) = m.host.search_all_orgs("walrusword", &[]);
        assert_eq!((hits.len(), skipped), (1, vec![m.b.clone()]));
        Ok(())
    }

    /// The cache keeps the name a sender had. A search that runs again must not bring it back.
    #[test]
    fn a_result_has_the_senders_current_name() -> Result<(), Box<dyn std::error::Error>> {
        let mut m = walrus_host()?;
        let names = |m: &MediaHost| -> Vec<String> {
            let rows = &m.host.view.conversation.messages;
            rows.iter().map(|r| r.sender.clone()).collect()
        };
        assert_eq!(names(&m), ["Old Name", "Old Name"]);
        let b = m.b.clone();
        let user = |name: &str| zmodel::UserSummary {
            id: UserId(2),
            full_name: name.to_owned(),
            is_bot: false,
            is_active: true,
            avatar_url: None,
        };
        if let Some(acct) = m.host.app_state.account_mut(&b) {
            acct.users.insert(UserId(2), user("Old Name"));
        }
        for body in [
            serde_json::json!({"id": 1, "type": "realm_user", "op": "update",
                "person": {"user_id": 2, "full_name": "New Name"}}),
            serde_json::json!({"id": 2, "type": "reaction", "op": "add", "message_id": 7,
                "user_id": 3, "emoji_name": "tada", "emoji_code": "1f389",
                "reaction_type": "unicode_emoji"}),
        ] {
            let event = SyncSignal::Event(serde_json::from_value(body)?);
            m.host
                .events_tx
                .send(HostEvent::Sync(b.clone(), Box::new(event)))?;
            m.host.poll_once();
            // The rows run by Account ID when their times and IDs are equal.
            assert_eq!(names(&m), ["Old Name", "New Name"]);
        }
        Ok(())
    }

    #[test]
    fn oversized_or_unreadable_org_logos_are_refused_permanently()
    -> Result<(), Box<dyn std::error::Error>> {
        for unreadable in [false, true] {
            let mut m = media_host()?;
            let a = m.a.clone();
            m.supervise(&a)?;
            let url = m.realm.join("/user_avatars/2/realm/icon.png")?.to_string();
            if let Some(acct) = m.host.app_state.account_mut(&a) {
                acct.realm_icon_url = Some(url.clone());
            }
            m.host.request_org_icons();
            let dummy = rune::Pixels::from_rgba(1, 1, vec![0, 0, 0, 255]);
            m.host.view.shared.org_icons.insert(a.clone(), dummy);
            let bytes = if unreadable {
                b"not an image".to_vec()
            } else {
                large_bmp(7)
            };
            m.host
                .media
                .decode_org_icon(&a, bytes, &mut m.host.view.shared.org_icons);
            if unreadable {
                let deadline = Instant::now() + Duration::from_secs(5);
                while m.host.view.shared.org_icons.contains_key(&a) && Instant::now() < deadline {
                    m.host
                        .media
                        .poll_org_icons(&mut m.host.view.shared.org_icons);
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            assert!(
                !m.host.view.shared.org_icons.contains_key(&a),
                "unreadable={unreadable}"
            );
            assert_eq!(m.host.media.pending_count(), 0);
            let before = m.host.vault.sent_commands.len();
            m.host.media.set_org_icon_retry_delay(Duration::ZERO);
            m.host.media.retry_due_org_icons();
            m.host.request_org_icons();
            assert_eq!(
                m.host.vault.sent_commands.len(),
                before,
                "unreadable={unreadable}"
            );
        }
        Ok(())
    }

    #[test]
    fn remove_account_cleans_all_per_account_ui_state_and_keeps_active_login()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        let (a, b) = (m.a.clone(), m.b.clone());
        let key = DraftKey::Conversation(ConversationKey::channel_topic(ChannelId(5), "images"));
        for id in [&a, &b] {
            m.host
                .view
                .expanded_all_topics
                .insert(id.clone(), BTreeSet::from([ChannelId(5)]));
            m.host.view.muted_channels_expanded.insert(id.clone(), true);
            m.host.view.push_intent(HostIntent::Upload(PendingUpload {
                account: id.clone(),
                key: key.clone(),
                path: PathBuf::from("a.png"),
            }));
        }

        m.host.remove_account(a.clone());
        assert!(!m.host.view.expanded_all_topics.contains_key(&a));
        assert!(!m.host.view.muted_channels_expanded.contains_key(&a));
        assert!(
            m.host
                .view
                .pending_intents()
                .iter()
                .all(|i| !matches!(i, HostIntent::Upload(u) if u.account == a))
        );
        assert!(m.host.view.expanded_all_topics.contains_key(&b));
        assert!(m.host.view.muted_channels_expanded.contains_key(&b));
        assert!(
            m.host
                .view
                .pending_intents()
                .iter()
                .any(|i| matches!(i, HostIntent::Upload(u) if u.account == b))
        );

        m.host.view.login.submitting = true;
        m.host.view.login.realm_url.replace_text("chat.new.test");
        m.host.remove_account(b);
        assert!(m.host.view.login.open);
        assert!(m.host.view.login.submitting);
        assert_eq!(m.host.view.login.realm_url.text, "chat.new.test");
        Ok(())
    }

    #[test]
    fn presence_clock_offset_and_realm_user_media_invalidation()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        let a = m.a.clone();
        let make_presence = |ts: f64| {
            HostEvent::Sync(
                a.clone(),
                Box::new(SyncSignal::PresenceUpdated {
                    response: zapi::UpdatePresenceResponse {
                        presences: BTreeMap::from([(
                            "11".to_owned(),
                            zapi::UserPresenceDto {
                                active_timestamp: Some(1_700_000_000),
                                idle_timestamp: None,
                            },
                        )]),
                        presence_last_update_id: Some(1),
                        server_timestamp: Some(ts),
                    },
                }),
            )
        };
        assert!(m.host.handle_event(make_presence(1_700_000_000.0)));
        assert!(!m.host.handle_event(make_presence(1_700_000_000.4)));
        assert!(m.host.handle_event(make_presence(1_700_000_005.0)));

        let foreign = m.foreign.clone();
        let upload = m.upload.clone();
        m.host
            .view
            .set_media_placeholder(foreign.clone(), MediaPlaceholder::External);
        m.host
            .view
            .set_media_placeholder(upload.clone(), MediaPlaceholder::Unavailable);
        let envelope = ZulipEventEnvelope {
            id: 2,
            event: ZulipEvent::RealmUser(zapi::RawEvent {
                op: Some("update".to_owned()),
                fields: serde_json::Map::new(),
            }),
        };
        m.host.on_event(a, envelope);
        assert_eq!(m.host.view.media_placeholder(&foreign), None);
        assert_eq!(
            m.host.view.media_placeholder(&upload),
            Some(MediaPlaceholder::Unavailable)
        );
        Ok(())
    }

    #[test]
    fn drain_actions_after_removal_handles_stale_select_and_surviving_cross_org_open()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        let (a, b) = (m.a.clone(), m.b.clone());
        let key = m
            .host
            .view
            .active_draft_key()
            .unwrap_or_else(|| panic!("no Draft to write in"));
        for action in [
            UiAction::RemoveAccount(a.clone()),
            UiAction::SelectAccount(a),
            UiAction::EditDraft {
                key,
                text: zmodel::DraftText("stale".to_owned()),
            },
        ] {
            m.host.view.push_action(action);
        }
        m.host.poll_once();
        assert!(
            m.host
                .app_state
                .account(&b)
                .is_some_and(|acct| acct.drafts.is_empty())
        );

        let mut m2 = media_host()?;
        let (a2, b2) = (m2.a.clone(), m2.b.clone());
        let conv = ConversationKey::channel_topic(ChannelId(5), "images");
        for action in [
            UiAction::RemoveAccount(a2),
            UiAction::OpenCrossOrgConversation {
                account: b2.clone(),
                conversation: conv.clone(),
            },
        ] {
            m2.host.view.push_action(action);
        }
        m2.host.poll_once();
        assert_eq!(m2.host.app_state.active_account, Some(b2.clone()));
        assert_eq!(
            m2.host
                .app_state
                .account(&b2)
                .and_then(|acct| acct.active_conversation.as_ref()),
            Some(&conv)
        );
        Ok(())
    }

    #[test]
    fn narrow_marks_roll_back_immediately_when_supervisor_is_absent()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut m = media_host()?;
        let a = m.a.clone();
        m.connect(&a)?;
        for (id, channel) in [(11, 5), (12, 6), (13, 7)] {
            m.host.app_state.accounts[0].unread.add_channel_message(
                MessageId(id),
                ChannelId(channel),
                "t",
            );
        }
        m.host
            .reduce_and_run(ModelInput::Ui(UiAction::MarkChannelRead(ChannelId(5))));
        m.res(&a).supervisor = None;
        for channel in [6, 7] {
            let action = UiAction::MarkChannelRead(ChannelId(channel));
            m.host.reduce_and_run(ModelInput::Ui(action));
        }
        m.host.on_signal(
            a,
            SyncSignal::Response(AccountResponse::FlagsUpdated {
                message_ids: vec![MessageId(11)],
                op: FlagOp::Add,
                flag: "read".to_owned(),
                result: Ok(()),
            }),
        );
        assert_eq!(
            m.host.app_state.accounts[0].unread.unread_message_ids(),
            [MessageId(12), MessageId(13)]
        );
        Ok(())
    }
}
