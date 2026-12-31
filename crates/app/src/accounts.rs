//! [`AccountVault`]: owns account credentials, `accounts.json`, per-Account stores,
//! background account removal, and live sync supervisors behind an injectable
//! [`AccountConnector`] port.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use url::Url;
use zapi::{ApiError, Credentials, RegisterRequest, RegisterResponse, SecretString, ZulipClient};
use zmodel::{
    AccountId, AppState, ConversationKey, DmInboxFlags, DraftKey, DraftText, OutboxEntry, UserId,
};
use zplatform::{PlatformError, SecretStore, StoredCredentials};
use zstore::{
    AccountIndex, AccountIndexEntry, AccountStore, DEFAULT_MAX_CACHED_MESSAGES, MediaCache,
    OutboxStore, SidebarSnapshot, StoreError, account_db_path, outbox_db_path, remove_account_db,
};
use zsync::{AccountSupervisor, SignalSender, SyncCommand, SyncConfig};
use zui::SignInReason;

use crate::derive_account_id;

/// `sync_state` key holding the open Conversation as JSON.
pub(crate) const ACTIVE_CONVERSATION_KEY: &str = "active_conversation";
/// `sync_state` key holding the auto-mark-read setting: `"1"` or `"0"`.
pub(crate) const AUTO_MARK_READ_KEY: &str = "auto_mark_read";
/// `sync_state` key holding local-only DM Inbox flags (pinned, archived, muted) as JSON.
pub(crate) const DM_INBOX_FLAGS_KEY: &str = "dm_inbox_flags";
/// The shortest time between two [`SyncCommand::ReportActivity`] for one Account.
pub(crate) const ACTIVITY_REPORT_INTERVAL: Duration = Duration::from_secs(30);
/// Upper bound for stopping every supervisor (each deletes its queue with a 5 s limit).
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(8);

/// Shown when a sign-in has nowhere to save the Organization.
pub(crate) const NO_DATA_DIR: &str = "There is no data directory to save this Organization in.";
/// Shown when a sign-in would take over the cache and API key of another Account.
pub(crate) const ID_TAKEN: &str =
    "This Organization cannot be added: its local ID is already in use.";

/// Handle to a running per-Account sync supervisor.
///
/// Production wraps [`AccountSupervisor`]; unit tests substitute an in-memory fake.
pub(crate) trait SupervisorPort: Send + Sync {
    fn send(&self, cmd: SyncCommand) -> bool;
    fn is_stopped(&self) -> bool;
    fn shutdown(self: Box<Self>) -> Pin<Box<dyn Future<Output = ()> + Send>>;
}

impl SupervisorPort for AccountSupervisor {
    fn send(&self, cmd: SyncCommand) -> bool {
        AccountSupervisor::send(self, cmd).is_ok()
    }

    fn is_stopped(&self) -> bool {
        AccountSupervisor::is_stopped(self)
    }

    fn shutdown(self: Box<Self>) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(AccountSupervisor::shutdown(*self))
    }
}

/// An authenticated client ready to drive an Account's supervisor.
pub(crate) enum AccountClient {
    Zulip(Box<ZulipClient>),
    #[cfg(test)]
    Fake,
}

impl AccountClient {
    pub(crate) fn zulip(client: ZulipClient) -> Self {
        Self::Zulip(Box::new(client))
    }
}

/// Verified server response from a login check, ready to store credentials and persist.
pub(crate) struct VerifiedLogin {
    pub(crate) realm_url: String,
    pub(crate) user_id: UserId,
    pub(crate) display_name: String,
    pub(crate) register: RegisterResponse,
    pub(crate) client: AccountClient,
}

/// Network port for sign-in verification, client construction, and supervisor spawning.
pub(crate) trait AccountConnector: Send + Sync {
    /// Checks `/server_settings`, verifies feature level, runs `/register` once to learn the
    /// user and initial state, and deletes that temporary queue.
    fn verify_login(
        &self,
        realm_url: Url,
        username: String,
        api_key: SecretString,
    ) -> Pin<Box<dyn Future<Output = Result<VerifiedLogin, String>> + Send>>;

    /// Builds an [`AccountClient`] from stored credentials.
    fn build_client(
        &self,
        realm_url: &str,
        username: String,
        api_key: SecretString,
    ) -> Result<AccountClient, ApiError>;

    /// Spawns a live supervisor for `id` using `client` and `signals`.
    fn spawn_supervisor(
        &self,
        id: AccountId,
        client: AccountClient,
        signals: SignalSender,
    ) -> Box<dyn SupervisorPort>;
}

/// Production connector backed by [`ZulipClient`] and [`AccountSupervisor`].
pub(crate) struct ZulipConnector;

impl AccountConnector for ZulipConnector {
    fn verify_login(
        &self,
        realm_url: Url,
        username: String,
        api_key: SecretString,
    ) -> Pin<Box<dyn Future<Output = Result<VerifiedLogin, String>> + Send>> {
        Box::pin(async move {
            let client = ZulipClient::new(Credentials {
                realm_url,
                username,
                api_key,
            })
            .map_err(|e| login_error(&e))?;
            let settings = client
                .server_settings()
                .await
                .map_err(|e| login_error(&e))?;
            zapi::check_feature_level(settings.zulip_feature_level).map_err(|e| login_error(&e))?;
            let register = client
                .register(&RegisterRequest::piluz())
                .await
                .map_err(|e| login_error(&e))?;
            if let Err(err) = client.delete_queue(&register.queue_id).await {
                tracing::debug!(error = %err, "could not delete the login event queue");
            }
            let user_id = register
                .user_id
                .ok_or_else(|| "The server did not report your user ID.".to_owned())?;
            let realm = client.realm_url().to_string();
            let display_name = register
                .realm_users
                .iter()
                .flatten()
                .find(|u| u.user_id == user_id)
                .map(|u| u.full_name.clone())
                .or_else(|| register.realm_name.clone())
                .unwrap_or_else(|| realm.clone());
            Ok(VerifiedLogin {
                realm_url: realm,
                user_id: UserId(user_id),
                display_name,
                register,
                client: AccountClient::zulip(client),
            })
        })
    }

    fn build_client(
        &self,
        realm_url: &str,
        username: String,
        api_key: SecretString,
    ) -> Result<AccountClient, ApiError> {
        let realm_url = Url::parse(realm_url).map_err(|e| ApiError::InvalidUrl(e.to_string()))?;
        ZulipClient::new(Credentials {
            realm_url,
            username,
            api_key,
        })
        .map(AccountClient::zulip)
    }

    fn spawn_supervisor(
        &self,
        id: AccountId,
        client: AccountClient,
        signals: SignalSender,
    ) -> Box<dyn SupervisorPort> {
        match client {
            AccountClient::Zulip(client) => Box::new(AccountSupervisor::spawn(
                id,
                *client,
                RegisterRequest::piluz(),
                SyncConfig::default(),
                signals,
            )),
            #[cfg(test)]
            AccountClient::Fake => {
                unreachable!("ZulipConnector only spawns real ZulipClient supervisors")
            }
        }
    }
}

/// Local resources of one Account.
pub(crate) struct AccountRes {
    pub(crate) store: AccountStore,
    pub(crate) outbox: OutboxStore,
    pub(crate) supervisor: Option<Box<dyn SupervisorPort>>,
    /// The queue of the newest `Registered` signal.
    pub(crate) last_queue_id: Option<String>,
    /// When `supervisor` was last told that the user is active.
    pub(crate) activity_reported: Option<Instant>,
}

impl AccountRes {
    pub(crate) fn new(store: AccountStore, outbox: OutboxStore) -> Self {
        Self {
            store,
            outbox,
            supervisor: None,
            last_queue_id: None,
            activity_reported: None,
        }
    }
}

/// The files of one Account.
pub(crate) struct AccountStores {
    pub(crate) store: AccountStore,
    pub(crate) outbox: OutboxStore,
    pub(crate) media: MediaCache,
}

impl AccountStores {
    pub(crate) fn open(data_dir: &Path, id: &AccountId) -> Result<Self, StoreError> {
        Ok(Self {
            store: AccountStore::open(account_db_path(data_dir, id)?)?,
            outbox: OutboxStore::new(outbox_db_path(data_dir, id)?),
            media: MediaCache::open(data_dir, id)?,
        })
    }
}

/// Per-Account local input restored from SQLite and the outbox file.
#[derive(Default)]
pub(crate) struct SavedAccountInput {
    pub(crate) auto_mark_read: Option<bool>,
    pub(crate) dm_inbox_flags: Option<DmInboxFlags>,
    pub(crate) drafts: Vec<(DraftKey, DraftText)>,
    pub(crate) outbox: Vec<OutboxEntry>,
}

/// Local stores opened and registered in [`AccountVault`] at cold start.
pub(crate) struct ReadyCachedAccount {
    pub(crate) snapshot: Option<SidebarSnapshot>,
    pub(crate) saved_active: Option<ConversationKey>,
    pub(crate) saved_input: SavedAccountInput,
    pub(crate) media: MediaCache,
}

/// Result of opening one cached Account at cold start.
pub(crate) enum OpenedCachedAccount {
    /// Local stores could not be opened; the Account is still listed so the user can remove it.
    Unreadable,
    /// Local stores opened and the Account is registered in [`AccountVault`].
    Ready(Box<ReadyCachedAccount>),
}

/// A login that passed every server check, with the API key already in the secret store.
pub(crate) struct LoginSuccess {
    pub(crate) entry: AccountIndexEntry,
    pub(crate) register: RegisterResponse,
    pub(crate) client: AccountClient,
    /// Held since before the API key was written. See [`AccountVault::key_writes`].
    pub(crate) key_guard: tokio::sync::OwnedMutexGuard<()>,
}

/// Result of [`AccountVault::complete_login`], ready for [`zmodel::AccountSignedIn`] and media
/// attachment.
pub(crate) struct CompletedLogin {
    pub(crate) account_id: AccountId,
    pub(crate) realm_url: String,
    pub(crate) realm_icon_url: Option<String>,
    pub(crate) register: RegisterResponse,
    pub(crate) saved_input: SavedAccountInput,
    pub(crate) media: MediaCache,
    pub(crate) client: AccountClient,
}

/// Background lifecycle events emitted by [`AccountVault`] tasks.
pub(crate) enum VaultEvent {
    ClientReady {
        account: AccountId,
        client: Box<AccountClient>,
    },
    CredentialsUnavailable {
        account: AccountId,
        reason: SignInReason,
    },
    LoginSucceeded(Box<LoginSuccess>),
    LoginFailed(String),
    RemovalFinished {
        account: AccountId,
        completed: bool,
    },
}

/// The background half of removing an Account: stopping its supervisor and deleting its API key.
struct Removal {
    account: AccountId,
    /// Set when the user signed in to the Account again before its key was deleted.
    keep_key: Arc<AtomicBool>,
    /// Returns whether nothing of the Account is left, as in [`VaultEvent::RemovalFinished`].
    task: tokio::task::JoinHandle<bool>,
}

/// Owns `accounts.json`, keychain access, per-Account SQLite/outbox stores, crash-safe account
/// removal, and per-Account sync supervisors.
pub(crate) struct AccountVault {
    data_dir: Option<PathBuf>,
    secret_store: Arc<dyn SecretStore>,
    index: Option<AccountIndex>,
    accounts: BTreeMap<AccountId, AccountRes>,
    removals: Vec<Removal>,
    /// Held to delete the API key of a removed Account, and by a sign-in from writing its key
    /// until [`Self::complete_login`]. Signing in to a removed Organization again thus either
    /// writes its key after the deletion or calls the deletion off.
    key_writes: Arc<tokio::sync::Mutex<()>>,
    connector: Arc<dyn AccountConnector>,
    /// Commands that found no supervisor, kept so unit tests can see what the model asked
    /// for while offline.
    #[cfg(test)]
    pub(crate) dropped_commands: Vec<SyncCommand>,
    /// Commands handed to a supervisor, for unit tests.
    #[cfg(test)]
    pub(crate) sent_commands: Vec<SyncCommand>,
}

impl AccountVault {
    pub(crate) fn new(data_dir: Option<PathBuf>, secret_store: Arc<dyn SecretStore>) -> Self {
        Self::with_connector(data_dir, secret_store, Arc::new(ZulipConnector))
    }

    pub(crate) fn with_connector(
        data_dir: Option<PathBuf>,
        secret_store: Arc<dyn SecretStore>,
        connector: Arc<dyn AccountConnector>,
    ) -> Self {
        Self {
            data_dir,
            secret_store,
            index: None,
            accounts: BTreeMap::new(),
            removals: Vec::new(),
            key_writes: Arc::new(tokio::sync::Mutex::new(())),
            connector,
            #[cfg(test)]
            dropped_commands: Vec::new(),
            #[cfg(test)]
            sent_commands: Vec::new(),
        }
    }

    pub(crate) fn data_dir(&self) -> Option<&Path> {
        self.data_dir.as_deref()
    }

    /// Empties open stores and the loaded index for an offline preview scene.
    pub(crate) fn reset_offline(&mut self) {
        self.accounts.clear();
        self.index = None;
    }

    /// Loads `accounts.json` from `data_dir` and returns the listed Accounts.
    pub(crate) fn load_index(&mut self) -> Vec<AccountIndexEntry> {
        let Some(data_dir) = &self.data_dir else {
            return Vec::new();
        };
        self.index = match AccountIndex::load(data_dir) {
            Ok(index) => Some(index),
            Err(err) => {
                tracing::warn!(error = %err, "could not read the account list");
                None
            }
        };
        self.index
            .as_ref()
            .map(|i| i.entries().to_vec())
            .unwrap_or_default()
    }

    /// Opens one cached Account's local stores, reads its sidebar snapshot, saved open
    /// Conversation, and saved Drafts/outbox/auto-mark-read, and registers its `AccountRes`.
    ///
    /// Does not prune the cache yet because the caller determines the fallback `active`
    /// Conversation from the restored sidebar snapshot before calling [`Self::prune_cache`].
    pub(crate) fn open_cached_account(&mut self, entry: &AccountIndexEntry) -> OpenedCachedAccount {
        let Some(data_dir) = &self.data_dir else {
            return OpenedCachedAccount::Unreadable;
        };
        let id = &entry.account_id;
        let mut stores = match AccountStores::open(data_dir, id) {
            Ok(stores) => stores,
            Err(err) => {
                tracing::warn!(account = %id, error = %err, "could not open the account cache");
                return OpenedCachedAccount::Unreadable;
            }
        };
        let snapshot = match stores.store.load_sidebar_snapshot() {
            Ok(snap) => Some(snap),
            Err(err) => {
                tracing::warn!(account = %id, error = %err, "could not read the sidebar cache");
                None
            }
        };
        let saved_active = stores
            .store
            .sync_value(ACTIVE_CONVERSATION_KEY)
            .ok()
            .flatten()
            .and_then(|json| serde_json::from_str::<ConversationKey>(&json).ok());
        let saved_input = read_saved_input(id, &mut stores);
        let AccountStores {
            store,
            outbox,
            media,
        } = stores;
        self.accounts
            .insert(id.clone(), AccountRes::new(store, outbox));
        OpenedCachedAccount::Ready(Box::new(ReadyCachedAccount {
            snapshot,
            saved_active,
            saved_input,
            media,
        }))
    }

    /// Prunes old cached messages for `id`, keeping `keep`.
    pub(crate) fn prune_account_cache(&self, id: &AccountId, keep: Option<&ConversationKey>) {
        if let Some(res) = self.accounts.get(id) {
            prune_cache(id, &res.store, keep);
        }
    }

    /// Spawns background credential loading for each listed `(account, realm_url)` that has an
    /// open local store.
    pub(crate) fn spawn_credential_loads<F>(
        &self,
        accounts: impl IntoIterator<Item = (AccountId, String)>,
        runtime: &tokio::runtime::Runtime,
        emit: F,
    ) where
        F: Fn(VaultEvent) + Send + Sync + Clone + 'static,
    {
        for (account, realm_url) in accounts {
            if !self.accounts.contains_key(&account) {
                continue;
            }
            let store = self.secret_store.clone();
            let connector = self.connector.clone();
            let emit = emit.clone();
            runtime.spawn(async move {
                let unavailable = |account: AccountId, reason: SignInReason| {
                    emit(VaultEvent::CredentialsUnavailable { account, reason });
                };
                let key = account.0.clone();
                let loaded = tokio::task::spawn_blocking(move || {
                    zplatform::load_credentials(store.as_ref(), &key)
                })
                .await;
                let mut creds = match loaded {
                    Ok(Ok(Some(creds))) => creds,
                    Ok(Ok(None)) => {
                        tracing::info!(account = %account, "no stored credentials; staying offline");
                        unavailable(account, SignInReason::MissingCredentials);
                        return;
                    }
                    Ok(Err(err)) => {
                        tracing::warn!(account = %account, error = %err, "could not read credentials");
                        unavailable(account, SignInReason::KeychainError);
                        return;
                    }
                    Err(_) => {
                        tracing::warn!(account = %account, "reading credentials did not finish");
                        unavailable(account, SignInReason::KeychainError);
                        return;
                    }
                };
                // Taken rather than cloned: `StoredCredentials` clears what is left when it drops.
                let username = std::mem::take(&mut creds.username);
                let api_key = SecretString::new(std::mem::take(&mut creds.api_key));
                match connector.build_client(&realm_url, username, api_key) {
                    Ok(client) => emit(VaultEvent::ClientReady {
                        account,
                        client: Box::new(client),
                    }),
                    // The keychain answered. A new sign-in replaces what cannot be used, such as
                    // a damaged URL.
                    Err(err) => {
                        tracing::warn!(account = %account, error = %err, "could not build the client");
                        unavailable(account, SignInReason::MissingCredentials);
                    }
                }
            });
        }
    }

    /// Deletes what earlier runs left of removed Accounts, such as an API key in a keychain that
    /// was locked.
    pub(crate) fn retry_removals<F>(&mut self, runtime: Option<&tokio::runtime::Runtime>, emit: F)
    where
        F: Fn(VaultEvent) + Send + Sync + Clone + 'static,
    {
        let Some(index) = &self.index else {
            return;
        };
        let listed = |id: &AccountId| index.entries().iter().any(|e| e.account_id == *id);
        let pending = index.pending_removals().iter();
        let unfinished: Vec<AccountId> = pending.filter(|id| !listed(id)).cloned().collect();
        for id in unfinished {
            let files_deleted = self.delete_files(&id, None);
            self.delete_sign_in(&id, None, files_deleted, runtime, emit.clone());
        }
    }

    /// Starts verifying `creds` against `realm_url` and storing the key in the background.
    /// Returns `Err(reason)` immediately if prerequisites (runtime, data dir, readable index) are
    /// missing.
    pub(crate) fn start_login<F>(
        &self,
        realm_url: Url,
        creds: StoredCredentials,
        runtime: Option<&tokio::runtime::Runtime>,
        emit: F,
    ) -> Result<(), String>
    where
        F: Fn(VaultEvent) + Send + Sync + 'static,
    {
        let Some(runtime) = runtime else {
            return Err("Signing in is not available in this offline preview.".to_owned());
        };
        // Read again rather than shared with `self.index`, which stays on this thread.
        let index = match self.data_dir.as_deref().map(AccountIndex::load) {
            Some(Ok(index)) => index,
            Some(Err(err)) => {
                tracing::warn!(error = %err, "could not read the account list");
                return Err("Could not read the list of Organizations.".to_owned());
            }
            None => {
                return Err(NO_DATA_DIR.to_owned());
            }
        };
        let store = self.secret_store.clone();
        let key_writes = self.key_writes.clone();
        let connector = self.connector.clone();
        runtime.spawn(async move {
            let event = match login(
                connector.as_ref(),
                realm_url,
                creds,
                store,
                key_writes,
                index,
            )
            .await
            {
                Ok(success) => VaultEvent::LoginSucceeded(Box::new(success)),
                Err(reason) => VaultEvent::LoginFailed(reason),
            };
            emit(event);
        });
        Ok(())
    }

    /// Commits a verified sign-in to `accounts.json`, opens (or reuses on re-auth) the Account's
    /// local stores, reads its saved Drafts/outbox/auto-mark-read, and installs its [`AccountRes`].
    pub(crate) fn complete_login(
        &mut self,
        success: LoginSuccess,
        existing_media: Option<MediaCache>,
    ) -> Result<CompletedLogin, String> {
        let LoginSuccess {
            entry,
            register,
            client,
            key_guard: _key_guard,
        } = success;
        let Some(data_dir) = self.data_dir.clone() else {
            return Err(NO_DATA_DIR.to_owned());
        };
        let id = entry.account_id.clone();
        if self.index.is_none() {
            self.index = AccountIndex::load(&data_dir).ok();
        }
        // The logo from before stays until the server says otherwise, which it may leave out.
        let mut entry = entry;
        entry.realm_icon_url = self
            .index
            .as_ref()
            .and_then(|i| i.entries().iter().find(|e| e.account_id == id))
            .and_then(|e| e.realm_icon_url.clone());
        // What an unfinished removal left would come back as this Account's messages and Drafts.
        // An ID waiting for removal belongs to no Account in the list.
        let unfinished = !self.accounts.contains_key(&id)
            && self
                .index
                .as_ref()
                .is_some_and(|index| index.pending_removals().contains(&id));
        if unfinished && !self.delete_files(&id, None) {
            return Err("Could not delete this Organization's old local cache.".to_owned());
        }
        // Checked before anything of the Account is touched: a server picks its users' IDs, so
        // it could aim for the ID of another Organization's Account.
        let saved = match self.index.as_mut() {
            Some(index) => index
                .upsert_checked(entry.clone())
                .and_then(|()| index.save())
                .map_err(|e| match e {
                    StoreError::AccountIdCollision => ID_TAKEN.to_owned(),
                    e => format!("Could not save this Organization locally: {e}"),
                }),
            None => Err("Could not read the list of Organizations.".to_owned()),
        };
        saved?;
        for removal in self.removals.iter().filter(|r| r.account == id) {
            removal.keep_key.store(true, Ordering::SeqCst);
        }
        // Signing in again keeps the Account's open store, which may hold writes in its queue.
        let opened = match self.accounts.remove(&id) {
            Some(old) => {
                if let Some(supervisor) = old.supervisor {
                    let _ = supervisor.send(SyncCommand::Shutdown);
                }
                if let Err(err) = old.store.flush_drafts() {
                    tracing::warn!(account = %id, error = %err, "could not flush drafts");
                }
                match existing_media {
                    Some(media) => Ok(AccountStores {
                        store: old.store,
                        outbox: old.outbox,
                        media,
                    }),
                    None => MediaCache::open(&data_dir, &id).map(|media| AccountStores {
                        store: old.store,
                        outbox: old.outbox,
                        media,
                    }),
                }
            }
            None => AccountStores::open(&data_dir, &id),
        };
        let mut stores = match opened {
            Ok(stores) => stores,
            Err(err) => {
                return Err(format!("Could not save this Organization locally: {err}"));
            }
        };
        let saved_input = read_saved_input(&id, &mut stores);
        let AccountStores {
            store,
            outbox,
            media,
        } = stores;
        self.accounts
            .insert(id.clone(), AccountRes::new(store, outbox));
        Ok(CompletedLogin {
            account_id: id,
            realm_url: entry.realm_url,
            realm_icon_url: entry.realm_icon_url,
            register,
            saved_input,
            media,
            client,
        })
    }

    /// Removes `id` from the Account list, closes and deletes its local files, and stops its
    /// supervisor and deletes its keychain entry in the background. Returns whether `accounts.json`
    /// was successfully saved.
    pub(crate) fn remove_account<F>(
        &mut self,
        id: &AccountId,
        media: Option<MediaCache>,
        runtime: Option<&tokio::runtime::Runtime>,
        emit: F,
    ) -> bool
    where
        F: Fn(VaultEvent) + Send + Sync + 'static,
    {
        self.remove_account_with_saver(id, media, runtime, emit, AccountIndex::save)
    }

    fn remove_account_with_saver<F, S>(
        &mut self,
        id: &AccountId,
        media: Option<MediaCache>,
        runtime: Option<&tokio::runtime::Runtime>,
        emit: F,
        mut save_fn: S,
    ) -> bool
    where
        F: Fn(VaultEvent) + Send + Sync + 'static,
        S: FnMut(&AccountIndex) -> Result<(), StoreError>,
    {
        let res = self.accounts.remove(id);
        // The list goes first, so a crash halfway does not bring back an emptied Account.
        let mut saved = true;
        if let Some(data_dir) = &self.data_dir {
            if self.index.is_none() {
                self.index = AccountIndex::load(data_dir).ok();
            }
            if let Some(index) = self.index.as_mut()
                && let Err(err) = index.mark_pending_removal(id.clone())
            {
                // No files or keychain entry can have an ID like this.
                tracing::warn!(account = %id, error = %err, "could not record the removal");
                index.remove(id);
            }
            saved = self.save_index_with(&mut save_fn);
        }
        let supervisor = match res {
            Some(res) => {
                // Its file goes below, which Windows allows only once it is closed.
                drop(res.outbox);
                // Dropping the store joins its writer thread, which then has nothing to write.
                if let Err(err) = res.store.flush_drafts() {
                    tracing::warn!(account = %id, error = %err, "could not flush drafts");
                }
                res.supervisor
            }
            None => None,
        };
        let files_deleted = self.delete_files(id, media);
        // Deleting the files may have made the room that was missing.
        saved = saved || self.save_index_with(&mut save_fn);
        self.delete_sign_in(id, supervisor, files_deleted, runtime, emit);
        saved
    }

    /// Takes Accounts of which nothing is left out of the pending removals. If that is not saved,
    /// the next start finds nothing to delete and clears them.
    pub(crate) fn forget_removals(&mut self, ids: &[AccountId]) {
        let Some(index) = self.index.as_mut() else {
            return;
        };
        let mut changed = false;
        for id in ids {
            changed |= index.clear_pending_removal(id);
        }
        if changed {
            self.save_index();
        }
    }

    /// Saves the logo URL of Account `id` in `accounts.json` if it changed, so the logo shows on
    /// the next start before the Account connects.
    pub(crate) fn save_realm_icon(&mut self, id: &AccountId, url: Option<String>) {
        let Some(index) = self.index.as_mut() else {
            return;
        };
        let changed = |e: &&AccountIndexEntry| e.account_id == *id && e.realm_icon_url != url;
        let Some(mut entry) = index.entries().iter().find(changed).cloned() else {
            return;
        };
        entry.realm_icon_url = url;
        match index.upsert(entry) {
            Ok(()) => {
                self.save_index();
            }
            Err(err) => {
                tracing::warn!(account = %id, error = %err, "could not save the organization logo");
            }
        }
    }

    fn save_index(&mut self) -> bool {
        self.save_index_with(AccountIndex::save)
    }

    fn save_index_with<S>(&self, mut save_fn: S) -> bool
    where
        S: FnMut(&AccountIndex) -> Result<(), StoreError>,
    {
        match self.index.as_ref().map(&mut save_fn) {
            Some(Ok(())) => true,
            Some(Err(err)) => {
                tracing::warn!(error = %err, "could not save the account list");
                false
            }
            None => {
                tracing::warn!("no account list to save");
                false
            }
        }
    }

    /// Deletes the database and the images of an Account whose store is closed. Returns whether
    /// all of them are gone.
    fn delete_files(&self, id: &AccountId, media: Option<MediaCache>) -> bool {
        let Some(data_dir) = &self.data_dir else {
            return true;
        };
        let db = remove_account_db(data_dir, id);
        if let Err(err) = &db {
            tracing::warn!(account = %id, error = %err, "could not delete the message cache");
        }
        let incoming = zstore::remove_incoming_drafts_of(data_dir, id);
        if let Err(err) = &incoming {
            tracing::warn!(account = %id, error = %err, "could not delete incoming drafts");
        }
        let images = match media {
            Some(media) => media.remove_all(),
            None => MediaCache::open(data_dir, id).and_then(MediaCache::remove_all),
        };
        if let Err(err) = &images {
            tracing::warn!(account = %id, error = %err, "could not delete the image cache");
        }
        db.is_ok() && incoming.is_ok() && images.is_ok()
    }

    /// Stops the supervisor of a removed Account (which deletes its event queue) and deletes the
    /// Account's API key. Both run on the network runtime, and [`Self::shutdown_runtime`] waits for
    /// them.
    fn delete_sign_in<F>(
        &mut self,
        id: &AccountId,
        supervisor: Option<Box<dyn SupervisorPort>>,
        files_deleted: bool,
        runtime: Option<&tokio::runtime::Runtime>,
        emit: F,
    ) where
        F: Fn(VaultEvent) + Send + Sync + 'static,
    {
        let Some(runtime) = runtime else {
            if delete_credentials(self.secret_store.as_ref(), id) && files_deleted {
                self.forget_removals(std::slice::from_ref(id));
            }
            return;
        };
        let keep_key = Arc::new(AtomicBool::new(false));
        let keep = keep_key.clone();
        let key_writes = self.key_writes.clone();
        let store = self.secret_store.clone();
        let account = id.clone();
        let delete_key = async move {
            let guard = key_writes.lock_owned().await;
            tokio::task::spawn_blocking(move || {
                let _guard = guard;
                if keep.load(Ordering::SeqCst) {
                    return false;
                }
                let completed = delete_credentials(store.as_ref(), &account) && files_deleted;
                // Under the lock, so that it arrives before the result of any later sign-in.
                emit(VaultEvent::RemovalFinished { account, completed });
                completed
            })
            .await
            .unwrap_or(false)
        };
        let stop = async move {
            if let Some(supervisor) = supervisor {
                supervisor.shutdown().await;
            }
        };
        let task = runtime.spawn(async move { tokio::join!(delete_key, stop).0 });
        self.removals.retain(|r| !r.task.is_finished());
        self.removals.push(Removal {
            account: id.clone(),
            keep_key,
            task,
        });
    }

    /// Spawns a new supervisor for `id`, stopping any previous one. Returns true when spawned.
    pub(crate) fn spawn_supervisor(
        &mut self,
        id: &AccountId,
        client: AccountClient,
        runtime: Option<&tokio::runtime::Runtime>,
        signals: Option<&SignalSender>,
    ) -> bool {
        let (Some(runtime), Some(signals)) = (runtime, signals) else {
            return false;
        };
        let Some(res) = self.accounts.get_mut(id) else {
            return false;
        };
        let _guard = runtime.enter();
        let supervisor = self
            .connector
            .spawn_supervisor(id.clone(), client, signals.clone());
        if let Some(old) = res.supervisor.replace(supervisor) {
            let _ = old.send(SyncCommand::Shutdown);
        }
        res.activity_reported = None;
        true
    }

    /// Hands `command` to `id`'s supervisor. Returns false when there is none or it stopped.
    pub(crate) fn send_command(&mut self, id: &AccountId, command: SyncCommand) -> bool {
        match self.accounts.get(id).and_then(|r| r.supervisor.as_ref()) {
            Some(supervisor) => {
                #[cfg(test)]
                let logged = command.clone();
                let sent = supervisor.send(command);
                #[cfg(test)]
                if sent {
                    self.sent_commands.push(logged);
                }
                if !sent {
                    tracing::debug!(account = %id, "supervisor stopped; command dropped");
                }
                sent
            }
            None => {
                tracing::debug!(account = %id, "offline; command dropped");
                #[cfg(test)]
                self.dropped_commands.push(command);
                false
            }
        }
    }

    /// Tells `id`'s supervisor that the user is active, at most once every
    /// [`ACTIVITY_REPORT_INTERVAL`].
    pub(crate) fn maybe_report_activity(&mut self, id: &AccountId) {
        let due = |res: &AccountRes| {
            res.supervisor.is_some()
                && res
                    .activity_reported
                    .is_none_or(|at| at.elapsed() >= ACTIVITY_REPORT_INTERVAL)
        };
        if self.accounts.get(id).is_some_and(due)
            && self.send_command(id, SyncCommand::ReportActivity)
            && let Some(res) = self.accounts.get_mut(id)
        {
            res.activity_reported = Some(Instant::now());
        }
    }

    /// Whether `id` has an open local store.
    pub(crate) fn contains(&self, id: &AccountId) -> bool {
        self.accounts.contains_key(id)
    }

    /// Whether a supervisor of `id` is currently running.
    pub(crate) fn is_supervised(&self, id: &AccountId) -> bool {
        self.accounts
            .get(id)
            .and_then(|r| r.supervisor.as_ref())
            .is_some_and(|s| !s.is_stopped())
    }

    /// Whether `id` has a supervisor slot populated (even if just stopping).
    pub(crate) fn has_supervisor(&self, id: &AccountId) -> bool {
        self.accounts
            .get(id)
            .is_some_and(|r| r.supervisor.is_some())
    }

    /// Forgets `id`'s supervisor (e.g. after `AuthFailed`).
    pub(crate) fn clear_supervisor(&mut self, id: &AccountId) {
        if let Some(res) = self.accounts.get_mut(id) {
            res.supervisor = None;
        }
    }

    pub(crate) fn last_queue_id(&self, id: &AccountId) -> Option<&str> {
        self.accounts.get(id)?.last_queue_id.as_deref()
    }

    pub(crate) fn set_last_queue_id(&mut self, id: &AccountId, queue_id: String) {
        if let Some(res) = self.accounts.get_mut(id) {
            res.last_queue_id = Some(queue_id);
        }
    }

    pub(crate) fn store(&self, id: &AccountId) -> Option<&AccountStore> {
        self.accounts.get(id).map(|r| &r.store)
    }

    pub(crate) fn store_mut(&mut self, id: &AccountId) -> Option<&mut AccountStore> {
        self.accounts.get_mut(id).map(|r| &mut r.store)
    }

    pub(crate) fn outbox_mut(&mut self, id: &AccountId) -> Option<&mut OutboxStore> {
        self.accounts.get_mut(id).map(|r| &mut r.outbox)
    }

    /// Flushes debounced Drafts, sidebar changes, and outbox entries for every open Account.
    pub(crate) fn flush_all(&mut self, app_state: &AppState) {
        for (id, res) in &mut self.accounts {
            if let Err(err) = res.store.flush_drafts() {
                tracing::warn!(account = %id, error = %err, "could not save drafts and the sidebar");
            }
            if let Some(acct) = app_state.account(id)
                && let Err(err) = res.outbox.flush(&acct.outbox)
            {
                tracing::warn!(account = %id, error = %err, "could not save the outbox");
            }
        }
    }

    /// Takes every running supervisor out of the vault for shutdown.
    pub(crate) fn take_supervisors(&mut self) -> Vec<Box<dyn SupervisorPort>> {
        self.accounts
            .values_mut()
            .filter_map(|a| a.supervisor.take())
            .collect()
    }

    /// Stops supervisors, waits for background removals up to [`SHUTDOWN_TIMEOUT`], shuts down
    /// `runtime`, and clears completed pending removals unless a login was still submitting.
    pub(crate) fn shutdown_runtime(
        &mut self,
        runtime: tokio::runtime::Runtime,
        supervisors: Vec<Box<dyn SupervisorPort>>,
        drain_already_removed: impl FnOnce() -> Vec<AccountId>,
        login_submitting: bool,
    ) {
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
        let mut removed = drain_already_removed();
        let handles: Vec<_> = supervisors
            .into_iter()
            .map(|s| runtime.spawn(s.shutdown()))
            .collect();
        let finished = runtime.block_on(async {
            tokio::time::timeout(SHUTDOWN_TIMEOUT, async {
                for removal in std::mem::take(&mut self.removals) {
                    let completed = removal.task.await.unwrap_or(false);
                    // Not if the Account has been added again since.
                    if completed && !removal.keep_key.load(Ordering::SeqCst) {
                        removed.push(removal.account);
                    }
                }
                for handle in handles {
                    let _ = handle.await;
                }
            })
            .await
            .is_ok()
        });
        runtime.shutdown_timeout(Duration::from_millis(500));
        // A sign-in cut short may have written its key after the old one was deleted. The next
        // start then deletes that one.
        if !login_submitting {
            self.forget_removals(&removed);
        }
        let shutdown_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        tracing::info!(shutdown_ms, clean = finished, "network stopped");
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.accounts.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn has_index(&self) -> bool {
        self.index.is_some()
    }

    #[cfg(test)]
    pub(crate) fn set_index(&mut self, index: AccountIndex) {
        self.index = Some(index);
    }

    #[cfg(test)]
    pub(crate) fn insert_res(&mut self, id: AccountId, res: AccountRes) {
        self.accounts.insert(id, res);
    }

    #[cfg(test)]
    pub(crate) fn remove_res(&mut self, id: &AccountId) -> Option<AccountRes> {
        self.accounts.remove(id)
    }

    #[cfg(test)]
    pub(crate) fn res_mut(&mut self, id: &AccountId) -> Option<&mut AccountRes> {
        self.accounts.get_mut(id)
    }

    #[cfg(test)]
    pub(crate) fn key_writes(&self) -> Arc<tokio::sync::Mutex<()>> {
        self.key_writes.clone()
    }

    #[cfg(test)]
    pub(crate) fn secret_store(&self) -> &Arc<dyn SecretStore> {
        &self.secret_store
    }
}

/// Reads the auto-mark-read setting, Drafts, and outbox from `stores`.
fn read_saved_input(id: &AccountId, stores: &mut AccountStores) -> SavedAccountInput {
    let mut input = SavedAccountInput::default();
    match stores.store.sync_value(AUTO_MARK_READ_KEY) {
        Ok(Some(value)) if value == "1" || value == "0" => {
            input.auto_mark_read = Some(value == "1");
        }
        Ok(_) => {}
        Err(err) => {
            tracing::warn!(account = %id, error = %err, "could not read the auto-mark-read setting");
        }
    }
    match stores.store.sync_value(DM_INBOX_FLAGS_KEY) {
        Ok(Some(value)) => match serde_json::from_str::<DmInboxFlags>(&value) {
            Ok(flags) => {
                input.dm_inbox_flags = Some(flags);
            }
            Err(err) => {
                tracing::warn!(account = %id, error = %err, "could not parse DM inbox flags");
            }
        },
        Ok(None) => {}
        Err(err) => {
            tracing::warn!(account = %id, error = %err, "could not read DM inbox flags");
        }
    }
    match stores.store.load_drafts() {
        Ok(drafts) => {
            input.drafts = drafts;
        }
        Err(err) => tracing::warn!(account = %id, error = %err, "could not read drafts"),
    }
    match stores.outbox.load() {
        Ok(entries) => {
            input.outbox = entries;
        }
        Err(err) => tracing::warn!(account = %id, error = %err, "could not read the outbox"),
    }
    input
}

/// Text for the login form, with keys, emails, and message bodies redacted.
pub(crate) fn login_error(err: &ApiError) -> String {
    match err {
        ApiError::UnsupportedFeatureLevel { found, minimum } => format!(
            "This server is too old: feature level {found}. Piluz needs Zulip 9.0 or later \
             (feature level {minimum})."
        ),
        ApiError::Unauthorized | ApiError::Http { status: 401, .. } => {
            "The server did not accept this email and API key.".to_owned()
        }
        // Transport errors can quote server text, so the message goes through the log
        // redactor before the form shows it.
        other => zplatform::logging::redact_str(&format!("Could not sign in: {other}")),
    }
}

/// The ID for the Account `user_id` on `realm_url`: the one in `index` when it was added before,
/// so that signing in again finds its cache and keychain entry, else a new one. Fails when
/// another Account owns the new one.
fn account_id_for(
    index: &AccountIndex,
    realm_url: &str,
    user_id: UserId,
) -> Result<AccountId, String> {
    if let Some(entry) = index.find_by_realm_user(realm_url, user_id) {
        return Ok(entry.account_id.clone());
    }
    let id = derive_account_id(realm_url, user_id.0);
    if index.entries().iter().any(|e| e.account_id == id) {
        return Err(ID_TAKEN.to_owned());
    }
    Ok(id)
}

/// Checks the server via `connector`, decides the Account's ID from `index`, and stores the
/// credentials under `key_writes`.
///
/// The plain key lives only inside `creds`, which clears it on drop; the connector gets its own
/// copy as a `SecretString`.
async fn login(
    connector: &dyn AccountConnector,
    realm_url: Url,
    creds: StoredCredentials,
    store: Arc<dyn SecretStore>,
    key_writes: Arc<tokio::sync::Mutex<()>>,
    index: AccountIndex,
) -> Result<LoginSuccess, String> {
    let verified = connector
        .verify_login(
            realm_url,
            creds.username.clone(),
            SecretString::new(creds.api_key.clone()),
        )
        .await?;
    let account_id = account_id_for(&index, &verified.realm_url, verified.user_id)?;
    let key = account_id.0.clone();
    let key_guard = key_writes.lock_owned().await;
    tokio::task::spawn_blocking(move || zplatform::store_credentials(store.as_ref(), &key, &creds))
        .await
        .map_err(|_| "Saving the API key was interrupted.".to_owned())?
        .map_err(|e| format!("Could not save the API key in the system keychain: {e}"))?;
    Ok(LoginSuccess {
        entry: AccountIndexEntry {
            account_id,
            realm_url: verified.realm_url,
            display_name: verified.display_name,
            user_id: verified.user_id,
            realm_icon_url: None,
        },
        register: verified.register,
        client: verified.client,
        key_guard,
    })
}

/// Deletes an Account's API key, and logs a failure by kind only. Returns whether the key is gone,
/// which it also is when there was none.
fn delete_credentials(store: &dyn SecretStore, id: &AccountId) -> bool {
    let Err(err) = store.delete(id.as_str()) else {
        return true;
    };
    let kind = match err {
        PlatformError::Unavailable(_) => "unavailable",
        PlatformError::Backend(_) => "backend",
        PlatformError::Logging(_) => "logging",
        PlatformError::Poisoned => "poisoned",
        PlatformError::UpdateRolledBack => "update rolled back",
        PlatformError::UpdateCancelled => "update cancelled",
    };
    tracing::warn!(account = %id, error = kind, "could not delete the stored sign-in");
    false
}

/// Has the store's writer thread delete messages past the cache limit, except those of `keep`.
pub(crate) fn prune_cache(id: &AccountId, store: &AccountStore, keep: Option<&ConversationKey>) {
    if let Err(err) = store.queue_prune_old_messages(DEFAULT_MAX_CACHED_MESSAGES, keep) {
        tracing::warn!(account = %id, error = %err, "could not delete old cached messages");
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use tokio::sync::mpsc;
    use zmodel::ChannelId;
    use zplatform::MemorySecretStore;

    use super::*;

    struct SpawnedSupervisor {
        stopped: Arc<AtomicBool>,
        shutdown_called: Arc<AtomicBool>,
    }

    struct FakeSupervisor {
        commands: Arc<Mutex<Vec<SyncCommand>>>,
        stopped: Arc<AtomicBool>,
        shutdown_called: Arc<AtomicBool>,
    }

    impl FakeSupervisor {
        fn new() -> (Self, SpawnedSupervisor) {
            let commands = Arc::new(Mutex::new(Vec::new()));
            let stopped = Arc::new(AtomicBool::new(false));
            let shutdown_called = Arc::new(AtomicBool::new(false));
            (
                Self {
                    commands,
                    stopped: stopped.clone(),
                    shutdown_called: shutdown_called.clone(),
                },
                SpawnedSupervisor {
                    stopped,
                    shutdown_called,
                },
            )
        }
    }

    impl SupervisorPort for FakeSupervisor {
        fn send(&self, cmd: SyncCommand) -> bool {
            if self.stopped.load(Ordering::SeqCst) {
                return false;
            }
            if matches!(cmd, SyncCommand::Shutdown) {
                self.stopped.store(true, Ordering::SeqCst);
            }
            if let Ok(mut list) = self.commands.lock() {
                list.push(cmd);
            }
            true
        }

        fn is_stopped(&self) -> bool {
            self.stopped.load(Ordering::SeqCst)
        }

        fn shutdown(self: Box<Self>) -> Pin<Box<dyn Future<Output = ()> + Send>> {
            let stopped = self.stopped;
            let shutdown_called = self.shutdown_called;
            Box::pin(async move {
                stopped.store(true, Ordering::SeqCst);
                shutdown_called.store(true, Ordering::SeqCst);
            })
        }
    }

    struct FakeConnector {
        user_id: UserId,
        display_name: String,
        spawned: Mutex<Vec<SpawnedSupervisor>>,
    }

    impl FakeConnector {
        fn new(user_id: u64, display_name: &str) -> Self {
            Self {
                user_id: UserId(user_id),
                display_name: display_name.to_owned(),
                spawned: Mutex::new(Vec::new()),
            }
        }
    }

    impl AccountConnector for FakeConnector {
        fn verify_login(
            &self,
            realm_url: Url,
            _username: String,
            _api_key: SecretString,
        ) -> Pin<Box<dyn Future<Output = Result<VerifiedLogin, String>> + Send>> {
            let user_id = self.user_id;
            let display_name = self.display_name.clone();
            Box::pin(async move {
                let register: RegisterResponse = serde_json::from_value(serde_json::json!({
                    "queue_id": "q-fake",
                    "last_event_id": -1,
                    "user_id": user_id.0,
                    "realm_name": "Fake Org",
                    "zulip_feature_level": 529
                }))
                .map_err(|e| e.to_string())?;
                Ok(VerifiedLogin {
                    realm_url: realm_url.to_string(),
                    user_id,
                    display_name,
                    register,
                    client: AccountClient::Fake,
                })
            })
        }

        fn build_client(
            &self,
            realm_url: &str,
            _username: String,
            _api_key: SecretString,
        ) -> Result<AccountClient, ApiError> {
            let _parsed = Url::parse(realm_url).map_err(|e| ApiError::InvalidUrl(e.to_string()))?;
            Ok(AccountClient::Fake)
        }

        fn spawn_supervisor(
            &self,
            _id: AccountId,
            _client: AccountClient,
            _signals: SignalSender,
        ) -> Box<dyn SupervisorPort> {
            let (sup, record) = FakeSupervisor::new();
            if let Ok(mut list) = self.spawned.lock() {
                list.push(record);
            }
            Box::new(sup)
        }
    }

    struct FailingSecretStore;

    impl SecretStore for FailingSecretStore {
        fn get(&self, _key: &str) -> Result<Option<String>, PlatformError> {
            Err(PlatformError::Backend("keychain locked".to_owned()))
        }

        fn set(&self, _key: &str, _value: &str) -> Result<(), PlatformError> {
            Err(PlatformError::Backend("keychain locked".to_owned()))
        }

        fn delete(&self, _key: &str) -> Result<(), PlatformError> {
            Err(PlatformError::Backend("keychain locked".to_owned()))
        }
    }

    fn test_runtime() -> Result<tokio::runtime::Runtime, std::io::Error> {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
    }

    #[test]
    fn sign_in_and_reauth_persist_credentials_and_preserve_stores()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let secrets = Arc::new(MemorySecretStore::new());
        let connector = Arc::new(FakeConnector::new(7, "Ada"));
        let mut vault = AccountVault::with_connector(
            Some(dir.path().to_path_buf()),
            secrets.clone(),
            connector.clone(),
        );
        let rt = test_runtime()?;
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (sig_tx, _sig_rx) = mpsc::unbounded_channel();

        let realm = Url::parse("https://chat.zune.test/")?;
        vault
            .start_login(
                realm.clone(),
                StoredCredentials {
                    username: "ada@zune.test".to_owned(),
                    api_key: "key-one".to_owned(),
                },
                Some(&rt),
                {
                    let tx = tx.clone();
                    move |ev| {
                        let _ = tx.send(ev);
                    }
                },
            )
            .map_err(std::io::Error::other)?;
        let Some(VaultEvent::LoginSucceeded(success)) = rt.block_on(rx.recv()) else {
            return Err("expected LoginSucceeded".into());
        };
        let completed = vault
            .complete_login(*success, None)
            .map_err(std::io::Error::other)?;
        let id = completed.account_id.clone();
        assert!(vault.contains(&id));
        assert!(zplatform::load_credentials(secrets.as_ref(), id.as_str())?.is_some());

        // Save a realm icon and a draft, spawn supervisor 1.
        vault.save_realm_icon(&id, Some("/icon.png".to_owned()));
        let key = DraftKey::Conversation(ConversationKey::channel_topic(ChannelId(5), "t"));
        if let Some(store) = vault.store(&id) {
            store.save_draft_debounced(&key, &DraftText("saved draft".to_owned()))?;
        }
        assert!(vault.spawn_supervisor(&id, completed.client, Some(&rt), Some(&sig_tx)));
        assert!(vault.is_supervised(&id));

        // Re-auth keeps the icon, stops supervisor 1, and reads the flushed draft back.
        vault
            .start_login(
                realm,
                StoredCredentials {
                    username: "ada@zune.test".to_owned(),
                    api_key: "key-two".to_owned(),
                },
                Some(&rt),
                move |ev| {
                    let _ = tx.send(ev);
                },
            )
            .map_err(std::io::Error::other)?;
        let Some(VaultEvent::LoginSucceeded(success2)) = rt.block_on(rx.recv()) else {
            return Err("expected second LoginSucceeded".into());
        };
        let completed2 = vault
            .complete_login(*success2, Some(completed.media))
            .map_err(std::io::Error::other)?;
        assert_eq!(completed2.account_id, id);
        assert_eq!(completed2.realm_icon_url.as_deref(), Some("/icon.png"));
        assert_eq!(
            completed2.saved_input.drafts,
            vec![(key, DraftText("saved draft".to_owned()))]
        );
        let first_stopped = connector
            .spawned
            .lock()
            .ok()
            .and_then(|list| list.first().map(|s| s.stopped.load(Ordering::SeqCst)))
            .unwrap_or(false);
        assert!(first_stopped, "re-auth must stop the previous supervisor");

        let sups = vault.take_supervisors();
        vault.shutdown_runtime(rt, sups, Vec::new, false);
        Ok(())
    }

    #[test]
    fn complete_login_refuses_account_id_collision() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let secrets = Arc::new(MemorySecretStore::new());
        let connector = Arc::new(FakeConnector::new(7, "Ada"));
        let mut vault =
            AccountVault::with_connector(Some(dir.path().to_path_buf()), secrets, connector);
        let id = AccountId("acct-taken".to_owned());
        let mut index = AccountIndex::load(dir.path())?;
        index.upsert(AccountIndexEntry {
            account_id: id.clone(),
            realm_url: "https://one.zune.test/".to_owned(),
            display_name: "Owner".to_owned(),
            user_id: UserId(1),
            realm_icon_url: None,
        })?;
        index.save()?;
        vault.set_index(index);

        let register: RegisterResponse = serde_json::from_value(serde_json::json!({
            "queue_id": "q",
            "last_event_id": -1,
            "user_id": 2
        }))?;
        let key_guard = vault.key_writes().try_lock_owned()?;
        let result = vault.complete_login(
            LoginSuccess {
                entry: AccountIndexEntry {
                    account_id: id,
                    realm_url: "https://two.zune.test/".to_owned(),
                    display_name: "Intruder".to_owned(),
                    user_id: UserId(2),
                    realm_icon_url: None,
                },
                register,
                client: AccountClient::Fake,
                key_guard,
            },
            None,
        );
        assert_eq!(result.err().as_deref(), Some(ID_TAKEN));
        Ok(())
    }

    #[test]
    fn credential_load_reports_missing_and_keychain_error() -> Result<(), Box<dyn std::error::Error>>
    {
        let dir = tempfile::tempdir()?;
        let id = AccountId("acct-a".to_owned());
        let entry = AccountIndexEntry {
            account_id: id.clone(),
            realm_url: "https://chat.zune.test/".to_owned(),
            display_name: "Ada".to_owned(),
            user_id: UserId(1),
            realm_icon_url: None,
        };
        let cases: [(Arc<dyn SecretStore>, SignInReason); 2] = [
            (
                Arc::new(MemorySecretStore::new()),
                SignInReason::MissingCredentials,
            ),
            (Arc::new(FailingSecretStore), SignInReason::KeychainError),
        ];
        for (store, expected) in cases {
            let mut vault = AccountVault::with_connector(
                Some(dir.path().to_path_buf()),
                store,
                Arc::new(FakeConnector::new(1, "Ada")),
            );
            assert!(matches!(
                vault.open_cached_account(&entry),
                OpenedCachedAccount::Ready { .. }
            ));
            let rt = test_runtime()?;
            let (tx, mut rx) = mpsc::unbounded_channel();
            vault.spawn_credential_loads([(id.clone(), entry.realm_url.clone())], &rt, move |ev| {
                let _ = tx.send(ev);
            });
            let event = rt.block_on(rx.recv());
            assert!(matches!(
                event,
                Some(VaultEvent::CredentialsUnavailable { account, reason })
                    if account == id && reason == expected
            ));
            let sups = vault.take_supervisors();
            vault.shutdown_runtime(rt, sups, Vec::new, false);
        }
        Ok(())
    }

    #[test]
    fn removal_retries_index_save_after_deleting_files_and_shutdown_clears_pending()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let secrets = Arc::new(MemorySecretStore::new());
        let connector = Arc::new(FakeConnector::new(1, "Ada"));
        let mut vault = AccountVault::with_connector(
            Some(dir.path().to_path_buf()),
            secrets.clone(),
            connector.clone(),
        );
        let id = AccountId("acct-rm".to_owned());
        let other = AccountId("acct-keep".to_owned());
        let mut index = AccountIndex::load(dir.path())?;
        for (acct, uid) in [(&id, 1), (&other, 2)] {
            index.upsert(AccountIndexEntry {
                account_id: acct.clone(),
                realm_url: "https://chat.zune.test/".to_owned(),
                display_name: "Ada".to_owned(),
                user_id: UserId(uid),
                realm_icon_url: None,
            })?;
        }
        index.save()?;
        vault.set_index(index);
        zplatform::store_credentials(
            secrets.as_ref(),
            id.as_str(),
            &StoredCredentials {
                username: "ada@zune.test".to_owned(),
                api_key: "secret-key".to_owned(),
            },
        )?;
        let OpenedCachedAccount::Ready(ready) = vault.open_cached_account(&AccountIndexEntry {
            account_id: id.clone(),
            realm_url: "https://chat.zune.test/".to_owned(),
            display_name: "Ada".to_owned(),
            user_id: UserId(1),
            realm_icon_url: None,
        }) else {
            return Err("expected Ready".into());
        };
        let media = ready.media;
        let rt = test_runtime()?;
        let (sig_tx, _sig_rx) = mpsc::unbounded_channel();
        assert!(vault.spawn_supervisor(&id, AccountClient::Fake, Some(&rt), Some(&sig_tx)));

        // First index save fails (simulating a full disk); after file deletion the retry succeeds.
        let mut failures_left = 1u32;
        let saved = vault.remove_account_with_saver(
            &id,
            Some(media),
            Some(&rt),
            |_| {},
            |idx| {
                if failures_left > 0 {
                    failures_left -= 1;
                    Err(StoreError::Io(std::io::Error::other("disk full")))
                } else {
                    idx.save()
                }
            },
        );
        assert!(saved);
        assert_eq!(failures_left, 0);
        assert!(!vault.contains(&id));

        // Shutdown waits for the removal task and supervisor shutdown, then clears pending_removals.
        let sups = vault.take_supervisors();
        vault.shutdown_runtime(rt, sups, Vec::new, false);

        let shutdown_ran = connector
            .spawned
            .lock()
            .ok()
            .and_then(|list| {
                list.first()
                    .map(|s| s.shutdown_called.load(Ordering::SeqCst))
            })
            .unwrap_or(false);
        assert!(shutdown_ran, "supervisor shutdown must run during removal");
        assert!(zplatform::load_credentials(secrets.as_ref(), id.as_str())?.is_none());
        let reloaded = AccountIndex::load(dir.path())?;
        assert_eq!(reloaded.entries().len(), 1);
        assert_eq!(reloaded.entries()[0].account_id, other);
        assert!(reloaded.pending_removals().is_empty());
        Ok(())
    }

    #[test]
    fn retry_removals_cleans_up_pending_entries_from_earlier_runs()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let secrets = Arc::new(MemorySecretStore::new());
        let id = AccountId("acct-leftover".to_owned());
        zplatform::store_credentials(
            secrets.as_ref(),
            id.as_str(),
            &StoredCredentials {
                username: "ada@zune.test".to_owned(),
                api_key: "secret-key".to_owned(),
            },
        )?;
        let mut index = AccountIndex::load(dir.path())?;
        index.mark_pending_removal(id.clone())?;
        index.save()?;

        let mut vault = AccountVault::with_connector(
            Some(dir.path().to_path_buf()),
            secrets.clone(),
            Arc::new(FakeConnector::new(1, "Ada")),
        );
        let entries = vault.load_index();
        assert!(entries.is_empty());
        // Offline retry deletes files and keychain synchronously and clears pending_removals.
        vault.retry_removals(None, |_| {});
        assert!(zplatform::load_credentials(secrets.as_ref(), id.as_str())?.is_none());
        let reloaded = AccountIndex::load(dir.path())?;
        assert!(reloaded.pending_removals().is_empty());
        Ok(())
    }
}
