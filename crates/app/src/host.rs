//! [`AppHost`]: the Rune app state that owns the model, the view projection, the per-Account
//! stores, and the sync supervisors.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rune::{Image, ImageCache, Waker};
use tokio::sync::mpsc;
use url::Url;
use zapi::{
    ApiError, ChannelTopicDto, Credentials, FlagOp, MessageDto, RegisterRequest, RegisterResponse,
    SecretString, SubmessageDto, ZulipClient, ZulipEvent,
};
use zmodel::{
    AccountId, AccountState, AppState, CachedMessagesLoaded, ChannelId, ConnectionChanged,
    ConversationKey, Effect, HISTORY_PAGE, HistoryLoaded, MessageId, MessageView, ModelInput,
    QueueReset, TopicSummary, TopicsLoaded, UiAction, UserId, VisibilityPolicy, reduce,
};
use zplatform::{SecretStore, StoredCredentials};
use zstore::{
    AccountIndex, AccountIndexEntry, AccountStore, CachedDmConversation, MediaCache,
    SidebarSnapshot, StoredMessage, StoredSubmessage, account_db_path,
};
use zsync::{AccountSupervisor, SignalSender, SyncCommand, SyncConfig, SyncSignal};
use zui::{HasViewState, LoginFormState, LoginSubmission, ZuneViewState};

use crate::{derive_account_id, resolve_data_dir, resolve_external_url, validate_realm_url};

/// `sync_state` key holding the open Conversation as JSON.
const ACTIVE_CONVERSATION_KEY: &str = "active_conversation";
/// Longest typing wakeup timer. A later expiry is re-armed by the poll after the wakeup.
const MAX_TYPING_WAKEUP_MS: u64 = 3_600_000;
/// Upper bound for stopping every supervisor (each deletes its queue with a 5 s limit).
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(8);

type UserTopics = Vec<(ChannelId, String, VisibilityPolicy)>;

/// Local resources of one Account.
struct AccountRes {
    store: AccountStore,
    media: MediaCache,
    realm: Option<Url>,
    /// Topic visibility policies, kept here because the unread tracker does not list them and
    /// the sidebar snapshot stores them.
    user_topics: UserTopics,
    supervisor: Option<AccountSupervisor>,
    /// The queue of the newest `Registered` signal.
    last_queue_id: Option<String>,
}

/// A login that passed every server check, with the API key already in the secret store.
struct LoginSuccess {
    entry: AccountIndexEntry,
    register: RegisterResponse,
    client: ZulipClient,
}

/// Results that background tasks hand back to the UI thread.
enum HostEvent {
    Sync(AccountId, SyncSignal),
    ClientReady {
        account: AccountId,
        client: ZulipClient,
    },
    LoginSucceeded(Box<LoginSuccess>),
    LoginFailed(String),
}

/// The state Rune runs: model, view projection, stores, and background work.
///
/// Network and keychain work happen on a Tokio runtime started by [`AppHost::start_runtime`];
/// their results come back through a channel drained by [`AppHost::poll_once`] on the UI
/// thread, which is also the only place the model and SQLite are touched.
pub struct AppHost {
    pub app_state: AppState,
    pub view: ZuneViewState,
    /// A scripted or preview scene: no supervisors, no keychain reads, no network.
    pub offline_scene: bool,
    /// Whether clicked links go to the OS opener. Off in tests.
    pub allow_external_open: bool,
    data_dir: Option<PathBuf>,
    secret_store: Arc<dyn SecretStore>,
    index: Option<AccountIndex>,
    accounts: BTreeMap<AccountId, AccountRes>,
    runtime: Option<tokio::runtime::Runtime>,
    waker: Option<Waker>,
    image_cache: Option<ImageCache>,
    events_tx: mpsc::UnboundedSender<HostEvent>,
    events_rx: mpsc::UnboundedReceiver<HostEvent>,
    signals_tx: Option<SignalSender>,
    pending_images: Vec<(String, Image)>,
    media_inflight: BTreeSet<String>,
    media_failed: BTreeSet<String>,
    media_dirty: bool,
    /// Origin of the model clock passed in [`ModelInput::Tick`].
    started_at: Instant,
    /// The typing expiry (model time) the pending wakeup timer is set for, and the handle
    /// that cancels it.
    typing_wakeup: Option<(u64, tokio::task::AbortHandle)>,
}

/// Counts only: no URLs, names, or message content.
impl fmt::Debug for AppHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppHost")
            .field("accounts", &self.app_state.accounts.len())
            .field("offline_scene", &self.offline_scene)
            .field("runtime", &self.runtime.is_some())
            .field("pending_images", &self.pending_images.len())
            .finish_non_exhaustive()
    }
}

impl HasViewState for AppHost {
    fn view_state(&self) -> &ZuneViewState {
        &self.view
    }

    fn view_state_mut(&mut self) -> &mut ZuneViewState {
        &mut self.view
    }
}

fn wake(waker: &Option<Waker>) {
    if let Some(w) = waker {
        w();
    }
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
        body: zrender::parse_zulip_html(&m.content_html, realm_url),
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

/// Server messages as cache rows. Messages the model cannot place in a Conversation are
/// skipped.
fn stored_rows(messages: &[MessageDto], realm_url: &str) -> Vec<StoredMessage> {
    messages
        .iter()
        .filter_map(|dto| {
            MessageView::from_dto(dto, realm_url)
                .map(|view| StoredMessage::from_view(&view, dto.content.clone()))
        })
        .collect()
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

/// The earliest typing expiry across Accounts, if anyone is typing.
fn earliest_typing_expiry(app: &AppState) -> Option<u64> {
    app.accounts
        .iter()
        .flat_map(|a| a.typing.values().flatten())
        .map(|e| e.expires_at_ms)
        .min()
}

fn user_topics_of(reg: &RegisterResponse) -> UserTopics {
    reg.user_topics
        .iter()
        .flatten()
        .filter_map(|t| {
            let policy = VisibilityPolicy::try_from(t.visibility_policy).ok()?;
            (policy != VisibilityPolicy::None)
                .then(|| (ChannelId(t.stream_id), t.topic_name.clone(), policy))
        })
        .collect()
}

fn snapshot_of(acct: &AccountState, user_topics: &UserTopics) -> SidebarSnapshot {
    SidebarSnapshot {
        realm_name: acct.realm_name.clone(),
        user_id: acct.user_id,
        feature_level: acct.feature_level,
        users: acct.users.values().cloned().collect(),
        channels: acct.channels.values().cloned().collect(),
        topics: acct.topics.iter().map(|(c, t)| (*c, t.clone())).collect(),
        user_topics: user_topics.clone(),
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
    }
}

/// Fills `acct` from a cached sidebar snapshot and returns its Topic visibility policies.
fn apply_snapshot(acct: &mut AccountState, snap: SidebarSnapshot) -> UserTopics {
    acct.realm_name = snap.realm_name;
    if snap.user_id.is_some() {
        acct.user_id = snap.user_id;
    }
    acct.feature_level = snap.feature_level;
    acct.users = snap.users.into_iter().map(|u| (u.id, u)).collect();
    for ch in &snap.channels {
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
    snap.user_topics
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

/// Text for the login form, with keys, emails, and message bodies redacted.
fn login_error(err: &ApiError) -> String {
    match err {
        ApiError::UnsupportedFeatureLevel { found, minimum } => format!(
            "This server is too old: feature level {found}. Zune needs Zulip 9.0 or later \
             (feature level {minimum})."
        ),
        ApiError::Unauthorized => "The server did not accept this email and API key.".to_owned(),
        ApiError::Http { status: 401, .. } => {
            "The server did not accept this email and API key.".to_owned()
        }
        // Transport errors can quote server text, so the message goes through the log
        // redactor before the form shows it.
        other => zplatform::logging::redact_str(&format!("Could not sign in: {other}")),
    }
}

/// Checks the server, registers once to learn the user and initial state, deletes that queue
/// so the supervisor owns the live one, and stores the credentials.
async fn login(
    sub: LoginSubmission,
    realm_url: Url,
    store: Arc<dyn SecretStore>,
) -> Result<LoginSuccess, String> {
    let (username, api_key) = sub.into_credentials();
    // The plain key lives only inside `StoredCredentials`, which clears it on drop; the
    // client gets its own copy as a `SecretString`.
    let creds = StoredCredentials { username, api_key };
    let client = ZulipClient::new(Credentials {
        realm_url,
        username: creds.username.clone(),
        api_key: SecretString::new(creds.api_key.clone()),
    })
    .map_err(|e| login_error(&e))?;
    let settings = client
        .server_settings()
        .await
        .map_err(|e| login_error(&e))?;
    zapi::check_feature_level(settings.zulip_feature_level).map_err(|e| login_error(&e))?;
    let register = client
        .register(&RegisterRequest::default())
        .await
        .map_err(|e| login_error(&e))?;
    if let Err(err) = client.delete_queue(&register.queue_id).await {
        tracing::debug!(error = %err, "could not delete the login event queue");
    }
    let user_id = register
        .user_id
        .ok_or_else(|| "The server did not report your user ID.".to_owned())?;
    let realm = client.realm_url().to_string();
    let account_id = derive_account_id(&realm, user_id);
    let display_name = register
        .realm_users
        .iter()
        .flatten()
        .find(|u| u.user_id == user_id)
        .map(|u| u.full_name.clone())
        .or_else(|| register.realm_name.clone())
        .unwrap_or_else(|| realm.clone());
    let key = account_id.0.clone();
    tokio::task::spawn_blocking(move || zplatform::store_credentials(store.as_ref(), &key, &creds))
        .await
        .map_err(|_| "Saving the API key was interrupted.".to_owned())?
        .map_err(|e| format!("Could not save the API key in the system keychain: {e}"))?;
    Ok(LoginSuccess {
        entry: AccountIndexEntry {
            account_id,
            realm_url: realm,
            display_name,
            user_id: UserId(user_id),
        },
        register,
        client,
    })
}

/// Hands `url` to the OS opener without waiting on it. Anything but `http` and `https` is
/// refused. The URL is passed as a single argument, never through a shell.
fn open_external(url: &Url) {
    if !matches!(url.scheme(), "http" | "https") {
        tracing::info!("refused to open a link with an unsupported scheme");
        return;
    }
    #[cfg(target_os = "windows")]
    {
        // `cmd /C start` re-parses its arguments, so it cannot carry an untrusted URL.
        // Windows support is deferred (docs/roadmap.md) until `ShellExecuteW` is wired.
        tracing::warn!("external links are not yet enabled on Windows");
    }
    #[cfg(not(target_os = "windows"))]
    {
        #[cfg(target_os = "macos")]
        let mut cmd = std::process::Command::new("open");
        #[cfg(not(target_os = "macos"))]
        let mut cmd = std::process::Command::new("xdg-open");
        cmd.arg(url.as_str());
        match cmd.spawn() {
            Ok(mut child) => {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
            }
            Err(err) => tracing::warn!(error = %err.kind(), "could not start the URL opener"),
        }
    }
}

impl AppHost {
    fn empty(data_dir: Option<PathBuf>, secret_store: Arc<dyn SecretStore>) -> Self {
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        Self {
            app_state: AppState::default(),
            view: ZuneViewState::default(),
            offline_scene: false,
            allow_external_open: false,
            data_dir,
            secret_store,
            index: None,
            accounts: BTreeMap::new(),
            runtime: None,
            waker: None,
            image_cache: None,
            events_tx,
            events_rx,
            signals_tx: None,
            pending_images: Vec::new(),
            media_inflight: BTreeSet::new(),
            media_failed: BTreeSet::new(),
            media_dirty: true,
            started_at: Instant::now(),
            typing_wakeup: None,
        }
    }

    /// Builds the host from the local cache alone: no network and no keychain access.
    ///
    /// Loads `accounts.json`, opens each Account's database and media cache, restores the
    /// sidebar snapshot and the open Conversation's newest cached messages, and projects the
    /// view. The login form opens when there is no Account.
    pub fn new_offline(data_dir: PathBuf, secret_store: Arc<dyn SecretStore>) -> Self {
        let started = Instant::now();
        let mut host = Self::empty(Some(data_dir.clone()), secret_store);
        host.index = match AccountIndex::load(&data_dir) {
            Ok(index) => Some(index),
            Err(err) => {
                tracing::warn!(error = %err, "could not read the account list");
                None
            }
        };
        let entries: Vec<AccountIndexEntry> = host
            .index
            .as_ref()
            .map(|i| i.entries().to_vec())
            .unwrap_or_default();
        let mut messages = 0usize;
        for entry in &entries {
            messages += host.load_cached_account(entry);
        }
        host.app_state.active_account = host.app_state.accounts.first().map(|a| a.id.clone());
        host.view = ZuneViewState::from_app_state(&host.app_state);
        host.view.open_login_if_empty();
        tracing::info!(
            cold_load_ms = elapsed_ms(started),
            accounts = host.app_state.accounts.len(),
            messages,
            "loaded cached state"
        );
        host
    }

    /// [`Self::new_offline`] on `ZUNE_DATA_DIR` (or the platform data directory) with the OS
    /// keychain as the secret store. Used by the binary's `AppSpec::init`.
    pub fn new_from_env() -> Self {
        let secret_store: Arc<dyn SecretStore> = Arc::from(zplatform::default_secret_store());
        let mut host = match resolve_data_dir() {
            Ok(dir) => Self::new_offline(dir, secret_store),
            Err(err) => {
                tracing::warn!(error = %err, "no data directory; nothing is saved");
                let mut host = Self::empty(None, secret_store);
                host.view = ZuneViewState::from_app_state(&host.app_state);
                host.view.open_login_if_empty();
                host
            }
        };
        host.allow_external_open = true;
        host
    }

    /// Opens one cached Account and returns how many messages it loaded.
    fn load_cached_account(&mut self, entry: &AccountIndexEntry) -> usize {
        let Some(data_dir) = &self.data_dir else {
            return 0;
        };
        let id = entry.account_id.clone();
        let opened = account_db_path(data_dir, &id)
            .and_then(AccountStore::open)
            .and_then(|store| Ok((store, MediaCache::open(data_dir, &id)?)));
        let (store, media) = match opened {
            Ok(pair) => pair,
            Err(err) => {
                tracing::warn!(account = %id, error = %err, "could not open the account cache");
                return 0;
            }
        };
        let mut acct = AccountState::new(id.clone(), entry.realm_url.clone());
        acct.user_id = Some(entry.user_id);
        let user_topics = match store.load_sidebar_snapshot() {
            Ok(snap) => apply_snapshot(&mut acct, snap),
            Err(err) => {
                tracing::warn!(account = %id, error = %err, "could not read the sidebar cache");
                Vec::new()
            }
        };
        let active = store
            .sync_value(ACTIVE_CONVERSATION_KEY)
            .ok()
            .flatten()
            .and_then(|json| serde_json::from_str::<ConversationKey>(&json).ok())
            .or_else(|| newest_cached_conversation(&acct));
        self.app_state.accounts.push(acct);
        self.accounts.insert(
            id.clone(),
            AccountRes {
                store,
                media,
                realm: Url::parse(&entry.realm_url).ok(),
                user_topics,
                supervisor: None,
                last_queue_id: None,
            },
        );
        let Some(conv) = active else {
            return 0;
        };
        if let Some(acct) = self.app_state.account_mut(&id) {
            acct.active_conversation = Some(conv.clone());
            acct.messages.reset(Some(conv.clone()));
        }
        self.load_cached_messages(&id, &conv, None)
    }

    /// Reads a page of cached messages (the newest, or those before `before`) into the model.
    fn load_cached_messages(
        &mut self,
        id: &AccountId,
        conv: &ConversationKey,
        before: Option<MessageId>,
    ) -> usize {
        let (Some(res), Some(acct)) = (self.accounts.get(id), self.app_state.account(id)) else {
            return 0;
        };
        let limit = HISTORY_PAGE as usize;
        let rows = match before {
            None => res.store.load_recent_messages(conv, limit),
            Some(before_id) => res.store.load_messages_before(conv, before_id, limit),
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
        if count > 0 {
            reduce(
                &mut self.app_state,
                ModelInput::CachedMessagesLoaded(CachedMessagesLoaded {
                    account: id.clone(),
                    conversation: conv.clone(),
                    messages,
                }),
            );
        }
        count
    }

    /// Empties the host for a deterministic preview scene that never reaches the network or
    /// the keychain.
    pub fn reset_offline_scene(&mut self) {
        self.shutdown();
        self.accounts.clear();
        self.index = None;
        self.app_state = AppState::default();
        self.view = ZuneViewState::from_app_state(&self.app_state);
        self.view.login.open = false;
        self.offline_scene = true;
        self.pending_images.clear();
        self.media_inflight.clear();
        self.media_failed.clear();
    }

    /// The `m1-rich` scene: the rich-content demo Organization.
    pub fn show_demo_rich(&mut self) {
        self.reset_offline_scene();
        self.app_state = zui::demo_app_state();
        self.view = ZuneViewState::demo_rich();
    }

    /// The `m2-live` scene: the demo Organization with edits, reactions, and a typing user.
    pub fn show_demo_live(&mut self) {
        self.reset_offline_scene();
        self.app_state = zui::demo_live_app_state();
        self.view = ZuneViewState::demo_live();
    }

    /// The `login` scene: no Organization, login form open.
    pub fn show_login(&mut self) {
        self.reset_offline_scene();
        self.view.login.open = true;
    }

    /// Starts background work: the Tokio runtime, image decoding (when `waker` is given),
    /// credential loading off the UI thread, and one supervisor per Account with stored
    /// credentials. Does nothing in an offline scene or when already started.
    pub fn start_runtime(&mut self, waker: Option<Waker>) {
        if self.offline_scene || self.runtime.is_some() {
            return;
        }
        let runtime = match tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("zune-net")
            .enable_all()
            .build()
        {
            Ok(rt) => rt,
            Err(err) => {
                tracing::error!(error = %err.kind(), "could not start the network runtime");
                return;
            }
        };
        self.image_cache = waker.clone().map(ImageCache::new);
        self.waker = waker;

        let (signals_tx, mut signals_rx) = mpsc::unbounded_channel::<(AccountId, SyncSignal)>();
        let events = self.events_tx.clone();
        let forward_waker = self.waker.clone();
        runtime.spawn(async move {
            while let Some((account, signal)) = signals_rx.recv().await {
                if events.send(HostEvent::Sync(account, signal)).is_err() {
                    break;
                }
                wake(&forward_waker);
            }
        });
        self.signals_tx = Some(signals_tx);

        for acct in &self.app_state.accounts {
            let account = acct.id.clone();
            let realm_url = acct.realm_url.clone();
            let store = self.secret_store.clone();
            let events = self.events_tx.clone();
            let waker = self.waker.clone();
            runtime.spawn(async move {
                let key = account.0.clone();
                let loaded = tokio::task::spawn_blocking(move || {
                    zplatform::load_credentials(store.as_ref(), &key)
                })
                .await;
                let mut creds = match loaded {
                    Ok(Ok(Some(creds))) => creds,
                    Ok(Ok(None)) => {
                        tracing::info!(account = %account, "no stored credentials; staying offline");
                        return;
                    }
                    Ok(Err(err)) => {
                        tracing::warn!(account = %account, error = %err, "could not read credentials");
                        return;
                    }
                    Err(_) => return,
                };
                let client = Url::parse(&realm_url)
                    .map_err(|e| ApiError::InvalidUrl(e.to_string()))
                    .and_then(|realm_url| {
                        ZulipClient::new(Credentials {
                            realm_url,
                            // Taken rather than cloned: `StoredCredentials` clears what is
                            // left when it drops.
                            username: std::mem::take(&mut creds.username),
                            api_key: SecretString::new(std::mem::take(&mut creds.api_key)),
                        })
                    });
                match client {
                    Ok(client) => {
                        let _ = events.send(HostEvent::ClientReady { account, client });
                        wake(&waker);
                    }
                    Err(err) => {
                        tracing::warn!(account = %account, error = %err, "could not build the client");
                    }
                }
            });
        }
        self.runtime = Some(runtime);
        self.media_dirty = true;
    }

    fn spawn_supervisor(&mut self, id: &AccountId, client: ZulipClient) {
        let (Some(runtime), Some(signals)) = (&self.runtime, &self.signals_tx) else {
            return;
        };
        let Some(res) = self.accounts.get_mut(id) else {
            return;
        };
        let _guard = runtime.enter();
        let supervisor = AccountSupervisor::spawn(
            id.clone(),
            client,
            RegisterRequest::default(),
            SyncConfig::default(),
            signals.clone(),
        );
        if let Some(old) = res.supervisor.replace(supervisor) {
            let _ = old.send(SyncCommand::Shutdown);
        }
    }

    /// The event queue ID of the newest registration for `id`, once the supervisor has
    /// registered.
    pub fn last_queue_id(&self, id: &AccountId) -> Option<&str> {
        self.accounts.get(id)?.last_queue_id.as_deref()
    }

    /// Advances the model clock to `now_ms` (never backwards) and drops expired typing
    /// indicators, re-projecting the view when one went away. Returns whether any did.
    pub fn tick_now(&mut self, now_ms: u64) -> bool {
        let changed = self.tick(now_ms);
        if changed {
            self.view.sync_from_app_state(&self.app_state);
            self.schedule_typing_wakeup();
        }
        changed
    }

    /// [`Self::tick_now`] without the view projection, which [`Self::poll_once`] does once
    /// for everything it applied.
    fn tick(&mut self, now_ms: u64) -> bool {
        let now_ms = now_ms.max(self.app_state.now_ms);
        let before = typing_entries(&self.app_state);
        let fx = reduce(&mut self.app_state, ModelInput::Tick { now_ms });
        self.run_effects(fx);
        typing_entries(&self.app_state) != before
    }

    /// Keeps one timer that wakes the UI thread when the earliest typing indicator expires.
    /// Nothing is scheduled while nobody is typing, a deadline whose timer is still pending
    /// is not scheduled again, and a timer whose deadline no longer applies is aborted.
    fn schedule_typing_wakeup(&mut self) {
        let deadline = earliest_typing_expiry(&self.app_state);
        // A finished timer for the same deadline was capped short of it, so it is re-armed.
        if let (Some(deadline), Some((scheduled, handle))) = (deadline, &self.typing_wakeup)
            && deadline == *scheduled
            && !handle.is_finished()
        {
            return;
        }
        self.cancel_typing_wakeup();
        let (Some(deadline), Some(runtime), Some(waker)) = (deadline, &self.runtime, &self.waker)
        else {
            return;
        };
        // Measured against the real clock, plus 1 ms so the tick after the wakeup is past
        // the deadline even when `tick_now` moved the model clock ahead. Capped at an hour so
        // an extreme server typing expiry cannot overflow the timer's `Instant`.
        let delay = deadline
            .saturating_sub(elapsed_ms(self.started_at))
            .saturating_add(1)
            .min(MAX_TYPING_WAKEUP_MS);
        let waker = Some(waker.clone());
        let task = runtime.spawn(async move {
            tokio::time::sleep(Duration::from_millis(delay)).await;
            wake(&waker);
        });
        self.typing_wakeup = Some((deadline, task.abort_handle()));
    }

    fn cancel_typing_wakeup(&mut self) {
        if let Some((_, handle)) = self.typing_wakeup.take() {
            handle.abort();
        }
    }

    /// Runs one round of UI-thread work and returns whether the view changed: advances the
    /// model clock, applies background results, drains the view's queued intents, re-projects
    /// the view, requests media for the open Conversation, and inserts decoded images.
    pub fn poll_once(&mut self) -> bool {
        // An idle tick changes nothing visible, so only expired typing counts as a change.
        let mut changed = self.tick(elapsed_ms(self.started_at));
        while let Ok(event) = self.events_rx.try_recv() {
            self.handle_event(event);
            changed = true;
        }
        changed |= self.drain_actions();
        changed |= self.drain_login();
        self.drain_open_urls();
        if changed {
            self.view.sync_from_app_state(&self.app_state);
        }
        if changed || self.media_dirty {
            self.media_dirty = false;
            self.request_media();
        }
        changed |= self.poll_pending_images();
        self.schedule_typing_wakeup();
        changed
    }

    fn handle_event(&mut self, event: HostEvent) {
        match event {
            HostEvent::Sync(account, signal) => self.on_signal(account, signal),
            HostEvent::ClientReady { account, client } => self.spawn_supervisor(&account, client),
            HostEvent::LoginSucceeded(success) => self.finish_login(*success),
            HostEvent::LoginFailed(reason) => {
                tracing::info!("sign-in failed");
                self.fail_login(reason);
            }
        }
    }

    fn on_signal(&mut self, id: AccountId, signal: SyncSignal) {
        match signal {
            SyncSignal::Registered(reg) => {
                if let Some(res) = self.accounts.get_mut(&id) {
                    res.user_topics = user_topics_of(&reg);
                    res.last_queue_id = Some(reg.queue_id.clone());
                }
                let fx = reduce(
                    &mut self.app_state,
                    ModelInput::QueueReset(QueueReset {
                        account: id.clone(),
                        register: Box::new(reg),
                    }),
                );
                self.save_snapshot(&id);
                self.run_effects(fx);
            }
            SyncSignal::TopicsLoaded { channel_id, topics } => {
                self.on_topics(&id, channel_id, topics);
            }
            SyncSignal::HistoryLoaded {
                conversation,
                response,
            } => {
                let fx = reduce(
                    &mut self.app_state,
                    ModelInput::HistoryLoaded(HistoryLoaded {
                        account: id,
                        conversation,
                        messages: response.messages,
                        found_oldest: response.found_oldest,
                        found_newest: response.found_newest,
                    }),
                );
                self.run_effects(fx);
            }
            SyncSignal::Event(envelope) => {
                // Events that change Topic lists, unread counts, or visibility policies.
                let sidebar = match &envelope.event {
                    ZulipEvent::Message { .. }
                    | ZulipEvent::Subscription { .. }
                    | ZulipEvent::UserTopic(_)
                    | ZulipEvent::DeleteMessage { .. } => true,
                    ZulipEvent::UpdateMessage {
                        subject,
                        new_stream_id,
                        ..
                    } => subject.is_some() || new_stream_id.is_some(),
                    _ => false,
                };
                if let (ZulipEvent::UserTopic(t), Some(res)) =
                    (&envelope.event, self.accounts.get_mut(&id))
                {
                    let channel = ChannelId(t.stream_id);
                    res.user_topics
                        .retain(|(c, name, _)| !(*c == channel && *name == t.topic_name));
                    if let Ok(policy) = VisibilityPolicy::try_from(t.visibility_policy)
                        && policy != VisibilityPolicy::None
                    {
                        res.user_topics
                            .push((channel, t.topic_name.clone(), policy));
                    }
                }
                let fx = reduce(
                    &mut self.app_state,
                    ModelInput::Server(id.clone(), envelope),
                );
                self.run_effects(fx);
                if sidebar {
                    self.save_snapshot(&id);
                }
            }
            SyncSignal::ConnectionState(state) => {
                reduce(
                    &mut self.app_state,
                    ModelInput::ConnectionChanged(ConnectionChanged { account: id, state }),
                );
            }
            SyncSignal::MediaFetched { url, result } => {
                self.media_inflight.remove(&url);
                match result {
                    Ok(bytes) => {
                        if let Some(res) = self.accounts.get(&id)
                            && let Err(err) = res.media.put(&url, &bytes)
                        {
                            tracing::warn!(error = %err, "media cache write failed");
                        }
                        self.decode_media(url, bytes);
                    }
                    Err(_) => {
                        tracing::debug!(account = %id, "media fetch failed; not retrying");
                        self.media_failed.insert(url);
                    }
                }
            }
            SyncSignal::QueueExpired => {
                tracing::info!(account = %id, "event queue expired; re-registering");
            }
            SyncSignal::Error(summary) => {
                tracing::warn!(account = %id, error = %summary, "sync error");
            }
            // Write results are not wired into the app yet.
            SyncSignal::SendFinished { .. }
            | SyncSignal::RawMessageLoaded { .. }
            | SyncSignal::EditMessageFinished { .. }
            | SyncSignal::DeleteMessageFinished { .. }
            | SyncSignal::ReactionFinished { .. }
            | SyncSignal::FileUploaded { .. } => {
                tracing::debug!(account = %id, "write result not handled yet");
            }
        }
    }

    fn on_topics(&mut self, id: &AccountId, channel_id: ChannelId, topics: Vec<ChannelTopicDto>) {
        let topics: Vec<TopicSummary> = topics
            .into_iter()
            .map(|t| TopicSummary {
                name: t.name,
                max_message_id: MessageId(t.max_id),
            })
            .collect();
        let newest = topics
            .iter()
            .max_by_key(|t| t.max_message_id)
            .map(|t| ConversationKey::channel_topic(channel_id, t.name.clone()));
        let fx = reduce(
            &mut self.app_state,
            ModelInput::TopicsLoaded(TopicsLoaded {
                account: id.clone(),
                channel_id,
                topics,
            }),
        );
        self.run_effects(fx);
        self.save_snapshot(id);
        // A fresh Account has nothing open yet: open its newest Topic so its last page of
        // messages loads without a click.
        let is_active = self.app_state.active_account.as_ref() == Some(id);
        let idle = self
            .app_state
            .account(id)
            .is_some_and(|a| a.active_conversation.is_none());
        if is_active
            && idle
            && let Some(conv) = newest
        {
            self.open_conversation(conv);
        }
    }

    /// Carries out model effects: fetches go to the supervisor and `*Local` effects to the
    /// Account's cache. Sending, drafts, flags, Topic visibility, notifications, and the tray
    /// badge are not wired yet.
    fn run_effects(&mut self, fx: Vec<Effect>) {
        for effect in fx {
            match effect {
                Effect::FetchHistory {
                    account,
                    conversation,
                    query,
                } => self.send_command(
                    &account,
                    SyncCommand::FetchHistory {
                        conversation,
                        query,
                    },
                ),
                Effect::FetchChannelTopics {
                    account,
                    channel_id,
                    allow_empty_topic_name,
                } => self.send_command(
                    &account,
                    SyncCommand::FetchChannelTopics {
                        channel_id,
                        allow_empty_topic_name,
                    },
                ),
                Effect::FetchMedia { account, url } => {
                    self.send_command(&account, SyncCommand::FetchMedia { url });
                }
                Effect::PersistMessages { account, messages } => {
                    self.persist_messages(&account, &messages);
                }
                Effect::ReconcileCachedMessages {
                    account,
                    conversation,
                    messages,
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
                    let rows = stored_rows(&messages, &realm_url);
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
                Effect::SendMessage { .. }
                | Effect::PersistDraft { .. }
                | Effect::ClearDraft { .. }
                | Effect::MarkFlags { .. }
                | Effect::UpdateUserTopic { .. }
                | Effect::Notify { .. }
                | Effect::SetTrayBadge { .. } => {}
                // M3 write effects; the host does not run them yet.
                Effect::FetchRawMessage { .. }
                | Effect::EditMessage { .. }
                | Effect::DeleteMessage { .. }
                | Effect::ToggleReaction { .. }
                | Effect::SetTyping { .. } => {}
            }
        }
    }

    /// Runs one write on the Account's cache and logs a failure with the Account ID and the
    /// store error only.
    fn with_store(
        &mut self,
        id: &AccountId,
        what: &'static str,
        write: impl FnOnce(&mut AccountStore) -> Result<(), zstore::StoreError>,
    ) {
        let Some(res) = self.accounts.get_mut(id) else {
            return;
        };
        if let Err(err) = write(&mut res.store) {
            tracing::warn!(account = %id, error = %err, "could not {what}");
        }
    }

    fn send_command(&self, id: &AccountId, command: SyncCommand) {
        match self.accounts.get(id).and_then(|r| r.supervisor.as_ref()) {
            Some(supervisor) => {
                if supervisor.send(command).is_err() {
                    tracing::debug!(account = %id, "supervisor stopped; command dropped");
                }
            }
            None => tracing::debug!(account = %id, "offline; command dropped"),
        }
    }

    fn persist_messages(&mut self, id: &AccountId, messages: &[MessageDto]) {
        let Some(realm_url) = self.app_state.account(id).map(|a| a.realm_url.clone()) else {
            return;
        };
        let rows = stored_rows(messages, &realm_url);
        self.with_store(id, "cache messages", |store| store.upsert_messages(&rows));
    }

    fn save_snapshot(&mut self, id: &AccountId) {
        let (Some(acct), Some(res)) = (self.app_state.account(id), self.accounts.get_mut(id))
        else {
            return;
        };
        let snapshot = snapshot_of(acct, &res.user_topics);
        if let Err(err) = res.store.save_sidebar_snapshot(&snapshot) {
            tracing::warn!(account = %id, error = %err, "could not cache the sidebar");
        }
    }

    fn drain_actions(&mut self) -> bool {
        let actions = std::mem::take(&mut self.view.pending_actions);
        let changed = !actions.is_empty();
        for action in actions {
            match action {
                UiAction::OpenConversation(conv) => self.open_conversation(conv),
                UiAction::LoadOlderMessages {
                    conversation,
                    before_id,
                } => {
                    if let Some(id) = self.app_state.active_account.clone() {
                        self.load_cached_messages(&id, &conversation, Some(before_id));
                    }
                    let fx = reduce(
                        &mut self.app_state,
                        ModelInput::Ui(UiAction::LoadOlderMessages {
                            conversation,
                            before_id,
                        }),
                    );
                    self.run_effects(fx);
                }
                other => {
                    let fx = reduce(&mut self.app_state, ModelInput::Ui(other));
                    self.run_effects(fx);
                }
            }
        }
        changed
    }

    /// Opens `conv` in the active Account: shows cached messages at once, remembers it for
    /// the next start, and asks the server for its newest page.
    fn open_conversation(&mut self, conv: ConversationKey) {
        let Some(id) = self.app_state.active_account.clone() else {
            return;
        };
        let fx = reduce(
            &mut self.app_state,
            ModelInput::Ui(UiAction::OpenConversation(conv.clone())),
        );
        if let Some(res) = self.accounts.get(&id) {
            let saved = serde_json::to_string(&conv)
                .map_err(|e| e.to_string())
                .and_then(|json| {
                    res.store
                        .set_sync_value(ACTIVE_CONVERSATION_KEY, &json)
                        .map_err(|e| e.to_string())
                });
            if let Err(err) = saved {
                tracing::warn!(account = %id, error = %err, "could not save the open conversation");
            }
        }
        self.load_cached_messages(&id, &conv, None);
        self.run_effects(fx);
        self.media_dirty = true;
    }

    fn fail_login(&mut self, reason: String) {
        self.view.login.submitting = false;
        self.view.login.error = Some(reason);
    }

    fn drain_login(&mut self) -> bool {
        let Some(sub) = self.view.pending_login.take() else {
            return false;
        };
        let realm_url = match validate_realm_url(&sub.realm_url) {
            Ok(url) => url,
            Err(reason) => {
                self.fail_login(reason);
                return true;
            }
        };
        let Some(runtime) = &self.runtime else {
            self.fail_login("Signing in is not available in this offline preview.".to_owned());
            return true;
        };
        let store = self.secret_store.clone();
        let events = self.events_tx.clone();
        let waker = self.waker.clone();
        runtime.spawn(async move {
            let event = match login(sub, realm_url, store).await {
                Ok(success) => HostEvent::LoginSucceeded(Box::new(success)),
                Err(reason) => HostEvent::LoginFailed(reason),
            };
            let _ = events.send(event);
            wake(&waker);
        });
        true
    }

    fn finish_login(&mut self, success: LoginSuccess) {
        let LoginSuccess {
            entry,
            register,
            client,
        } = success;
        let Some(data_dir) = self.data_dir.clone() else {
            self.fail_login("There is no data directory to save this Organization in.".to_owned());
            return;
        };
        let id = entry.account_id.clone();
        if self.index.is_none() {
            self.index = AccountIndex::load(&data_dir).ok();
        }
        let saved = match self.index.as_mut() {
            Some(index) => index
                .upsert(entry.clone())
                .and_then(|()| index.save())
                .map_err(|e| e.to_string()),
            None => Err("the account list is unreadable".to_owned()),
        };
        let opened = saved.and_then(|()| {
            account_db_path(&data_dir, &id)
                .and_then(AccountStore::open)
                .and_then(|store| Ok((store, MediaCache::open(&data_dir, &id)?)))
                .map_err(|e| e.to_string())
        });
        let (store, media) = match opened {
            Ok(pair) => pair,
            Err(err) => {
                self.fail_login(format!("Could not save this Organization locally: {err}"));
                return;
            }
        };
        if let Some(old) = self.accounts.remove(&id)
            && let Some(supervisor) = old.supervisor
        {
            let _ = supervisor.send(SyncCommand::Shutdown);
        }
        self.app_state.accounts.retain(|a| a.id != id);
        self.app_state
            .accounts
            .push(AccountState::new(id.clone(), entry.realm_url.clone()));
        self.accounts.insert(
            id.clone(),
            AccountRes {
                store,
                media,
                realm: Url::parse(&entry.realm_url).ok(),
                user_topics: user_topics_of(&register),
                supervisor: None,
                last_queue_id: None,
            },
        );
        reduce(
            &mut self.app_state,
            ModelInput::Ui(UiAction::SelectAccount(id.clone())),
        );
        let fx = reduce(
            &mut self.app_state,
            ModelInput::QueueReset(QueueReset {
                account: id.clone(),
                register: Box::new(register),
            }),
        );
        self.save_snapshot(&id);
        self.view.login = LoginFormState::default();
        self.spawn_supervisor(&id, client);
        self.run_effects(fx);
        tracing::info!(account = %id, "organization added");
    }

    fn drain_open_urls(&mut self) {
        let urls = std::mem::take(&mut self.view.pending_open_urls);
        if urls.is_empty() {
            return;
        }
        let realm = self.app_state.active().map(|a| a.realm_url.clone());
        for raw in urls {
            match resolve_external_url(&raw, realm.as_deref()) {
                Some(url) if self.allow_external_open => open_external(&url),
                Some(_) => tracing::debug!("external links are disabled"),
                None => tracing::info!("refused to open a link with an unsupported scheme"),
            }
        }
    }

    fn decode_media(&mut self, url: String, bytes: Vec<u8>) {
        if let Some(cache) = &self.image_cache {
            let image = cache.load(bytes);
            self.pending_images.push((url, image));
        }
    }

    /// Requests every image the open Conversation shows that is not decoded yet: from the
    /// disk cache when present, otherwise from the server for same-origin uploads and avatars.
    fn request_media(&mut self) {
        if self.image_cache.is_none() {
            return;
        }
        let Some(id) = self.app_state.active_account.clone() else {
            return;
        };
        let Some(res) = self.accounts.get(&id) else {
            return;
        };
        let mut hits = Vec::new();
        let mut fetches = Vec::new();
        for url in self.view.referenced_media_urls() {
            if self.view.media.contains_key(&url)
                || self.media_inflight.contains(&url)
                || self.media_failed.contains(&url)
                || self.pending_images.iter().any(|(u, _)| *u == url)
            {
                continue;
            }
            match res.media.get(&url) {
                Ok(Some(bytes)) => {
                    hits.push((url, bytes));
                    continue;
                }
                Ok(None) => {}
                Err(err) => tracing::warn!(error = %err, "media cache read failed"),
            }
            if res.supervisor.is_some()
                && res
                    .realm
                    .as_ref()
                    .is_some_and(|r| ZulipClient::is_authorized_media_url(r, &url))
            {
                fetches.push(url);
            }
        }
        for (url, bytes) in hits {
            self.decode_media(url, bytes);
        }
        for url in fetches {
            self.media_inflight.insert(url.clone());
            self.send_command(&id, SyncCommand::FetchMedia { url });
        }
    }

    fn poll_pending_images(&mut self) -> bool {
        let mut changed = false;
        for (url, image) in std::mem::take(&mut self.pending_images) {
            if image.error().is_some() {
                tracing::debug!("media decode failed");
                self.media_failed.insert(url);
            } else if image.is_ready() {
                self.view.insert_media(url, image.pixels().clone());
                changed = true;
            } else {
                self.pending_images.push((url, image));
            }
        }
        changed
    }

    /// Stops every supervisor (each deletes its event queue) within a bounded time, then the
    /// runtime. Also run on drop.
    pub fn shutdown(&mut self) {
        self.cancel_typing_wakeup();
        let supervisors: Vec<AccountSupervisor> = self
            .accounts
            .values_mut()
            .filter_map(|a| a.supervisor.take())
            .collect();
        self.signals_tx = None;
        self.image_cache = None;
        let Some(runtime) = self.runtime.take() else {
            return;
        };
        if tokio::runtime::Handle::try_current().is_ok() {
            // Blocking is not allowed inside another runtime: ask the loops to stop and let
            // the runtime cancel what is left.
            for supervisor in &supervisors {
                let _ = supervisor.send(SyncCommand::Shutdown);
            }
            runtime.shutdown_background();
            return;
        }
        let started = Instant::now();
        let handles: Vec<_> = supervisors
            .into_iter()
            .map(|s| runtime.spawn(s.shutdown()))
            .collect();
        let finished = runtime.block_on(async {
            tokio::time::timeout(SHUTDOWN_TIMEOUT, async {
                for handle in handles {
                    let _ = handle.await;
                }
            })
            .await
            .is_ok()
        });
        runtime.shutdown_timeout(Duration::from_millis(500));
        tracing::info!(
            shutdown_ms = elapsed_ms(started),
            clean = finished,
            "network stopped"
        );
    }
}

impl Drop for AppHost {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use zmodel::TypingEntry;
    use zplatform::MemorySecretStore;

    use super::*;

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
        assert_eq!(host.typing_wakeup.as_ref().map(|w| w.0), Some(deadline));
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(wakes.load(Ordering::SeqCst), 1, "one timer per deadline");
        assert!(host.poll_once(), "expiry is a change");
        assert!(host.app_state.accounts[0].typing.is_empty());
        assert!(host.typing_wakeup.is_none());

        assert!(!host.poll_once());
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(wakes.load(Ordering::SeqCst), 1, "woke after typing ended");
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
        assert_eq!(host.typing_wakeup.as_ref().map(|w| w.0), Some(soon));

        // The earlier typer goes away: its timer is replaced by one for the later typer.
        host.app_state.accounts[0]
            .typing
            .insert(conv.clone(), vec![entry(3, later)]);
        host.poll_once();
        assert_eq!(host.typing_wakeup.as_ref().map(|w| w.0), Some(later));

        // Typing stops: no timer is left.
        host.app_state.accounts[0].typing.clear();
        host.poll_once();
        assert!(host.typing_wakeup.is_none());
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(wakes.load(Ordering::SeqCst), 0, "a cancelled timer fired");

        // Shutdown aborts a pending timer too.
        let deadline = elapsed_ms(host.started_at) + 150;
        set_typing(&mut host, deadline);
        host.poll_once();
        assert!(host.typing_wakeup.is_some());
        host.shutdown();
        assert!(host.typing_wakeup.is_none());
    }

    #[test]
    fn extreme_typing_expiry_leaves_a_live_timer() {
        let (mut host, wakes) = typing_host();
        set_typing(&mut host, u64::MAX - 1);
        host.poll_once();
        let pending = host.typing_wakeup.as_ref().map(|w| w.0);
        assert_eq!(pending, Some(u64::MAX - 1), "extreme expiry scheduled");
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(wakes.load(Ordering::SeqCst), 0);
        // A timer task that panicked on its deadline would already be finished.
        assert!(
            host.typing_wakeup
                .as_ref()
                .is_some_and(|w| !w.1.is_finished()),
            "timer task ended early"
        );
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
}
