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
    ApiError, ChannelTopicDto, Credentials, MessageDto, RegisterRequest, RegisterResponse,
    SecretString, ZulipClient, ZulipEvent,
};
use zmodel::{
    AccountId, AccountState, AppState, CachedMessagesLoaded, ChannelId, ConnectionChanged,
    ConversationKey, Effect, HISTORY_PAGE, HistoryLoaded, MessageId, MessageView, ModelInput,
    QueueReset, TopicSummary, TopicsLoaded, UiAction, UserId, VisibilityPolicy, reduce,
};
use zplatform::{SecretStore, StoredCredentials};
use zstore::{
    AccountIndex, AccountIndexEntry, AccountStore, CachedDmConversation, MediaCache,
    SidebarSnapshot, StoredMessage, account_db_path,
};
use zsync::{AccountSupervisor, SignalSender, SyncCommand, SyncConfig, SyncSignal};
use zui::{HasViewState, LoginFormState, LoginSubmission, ZuneViewState};

use crate::{derive_account_id, resolve_data_dir, resolve_external_url, validate_realm_url};

/// `sync_state` key holding the open Conversation as JSON.
const ACTIVE_CONVERSATION_KEY: &str = "active_conversation";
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

/// A cached row as the model's view type. Widgets are not cached, so polls and todo lists
/// appear once the server copy arrives. Flags are sorted and deduplicated because rows cached
/// before M2 may hold them in server order.
fn stored_to_view(m: &StoredMessage, realm_url: &str) -> MessageView {
    let mut flags = m.flags.clone();
    flags.sort();
    flags.dedup();
    MessageView {
        id: m.id,
        sender_id: m.sender_id,
        sender_name: m.sender_name.clone(),
        timestamp: m.timestamp,
        conversation: m.conversation.clone(),
        body: zrender::parse_zulip_html(&m.content_html, realm_url),
        flags,
        widget: None,
        last_edit_timestamp: None,
        reactions: Vec::new(),
        submessages: Vec::new(),
    }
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

/// Whether `url` is an upload or avatar on the Account's own origin, the only media the
/// supervisor may fetch with credentials.
fn is_fetchable_media(url: &str, realm: &Url) -> bool {
    let Ok(target) = realm.join(url) else {
        return false;
    };
    target.origin() == realm.origin()
        && (target.path().starts_with("/user_uploads/")
            || target.path().starts_with("/user_avatars/"))
}

/// Text for the login form. `ApiError` messages carry no keys, emails, or bodies.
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
        other => format!("Could not sign in: {other}"),
    }
}

/// Checks the server, registers once to learn the user and initial state, deletes that queue
/// so the supervisor owns the live one, and stores the credentials.
async fn login(
    sub: LoginSubmission,
    realm_url: Url,
    store: Arc<dyn SecretStore>,
) -> Result<LoginSuccess, String> {
    let LoginSubmission { email, api_key, .. } = sub;
    let client = ZulipClient::new(Credentials {
        realm_url,
        username: email.clone(),
        api_key: SecretString::new(api_key.clone()),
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
    let creds = StoredCredentials {
        username: email,
        api_key,
    };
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

/// Hands `url` (already limited to http and https) to the OS opener without waiting on it.
fn open_external(url: &str) {
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = std::process::Command::new("open");
        c.arg(url);
        c
    };
    #[cfg(target_os = "windows")]
    let mut cmd = {
        // `start` runs through cmd's parser, so its metacharacters are escaped with `^`.
        let escaped: String = url
            .chars()
            .flat_map(|ch| {
                let caret = matches!(
                    ch,
                    '^' | '&' | '|' | '<' | '>' | '(' | ')' | '%' | '!' | '"'
                );
                caret.then_some('^').into_iter().chain([ch])
            })
            .collect();
        let mut c = std::process::Command::new("cmd");
        c.args(["/C", "start", "\"\""]).arg(escaped);
        c
    };
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let mut cmd = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(url);
        c
    };
    match cmd.spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(err) => tracing::warn!(error = %err.kind(), "could not start the URL opener"),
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
                let creds = match loaded {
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
                            username: creds.username.clone(),
                            api_key: SecretString::new(creds.api_key.clone()),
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

    /// Runs one round of UI-thread work and returns whether the view changed: applies
    /// background results, drains the view's queued intents, re-projects the view, requests
    /// media for the open Conversation, and inserts decoded images.
    pub fn poll_once(&mut self) -> bool {
        let mut changed = false;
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
                let sidebar = matches!(
                    envelope.event,
                    ZulipEvent::Message { .. }
                        | ZulipEvent::Subscription { .. }
                        | ZulipEvent::UserTopic(_)
                );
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

    /// Carries out model effects. M1 is read-only, so sending, drafts, flags, Topic
    /// visibility, notifications, and the tray badge are not wired yet.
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
                Effect::PersistMessages { account, messages }
                // Until M2 cache reconciliation lands, a resynced page is stored like any
                // other history page so the offline cache keeps filling.
                | Effect::ReconcileCachedMessages {
                    account, messages, ..
                } => {
                    self.persist_messages(&account, &messages);
                }
                Effect::SendMessage { .. }
                | Effect::PersistDraft { .. }
                | Effect::ClearDraft { .. }
                | Effect::MarkFlags { .. }
                | Effect::UpdateUserTopic { .. }
                | Effect::Notify { .. }
                | Effect::SetTrayBadge { .. }
                | Effect::DeleteMessagesLocal { .. }
                | Effect::UpdateMessageLocal { .. }
                | Effect::MoveMessagesLocal { .. }
                | Effect::UpdateMessageFlagsLocal { .. }
                | Effect::UpdateReactionLocal { .. }
                | Effect::AppendSubmessageLocal { .. } => {}
            }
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
        let rows: Vec<StoredMessage> = messages
            .iter()
            .filter_map(|dto| {
                MessageView::from_dto(dto, &realm_url)
                    .map(|view| StoredMessage::from_view(&view, dto.content.clone()))
            })
            .collect();
        if let Some(res) = self.accounts.get_mut(id)
            && let Err(err) = res.store.upsert_messages(&rows)
        {
            tracing::warn!(account = %id, error = %err, "could not cache messages");
        }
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
                Some(url) if self.allow_external_open => open_external(url.as_str()),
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
                    .is_some_and(|r| is_fetchable_media(&url, r))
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
