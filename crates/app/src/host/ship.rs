//! Browser sign-in, the `zulip://` opt-in, incoming links, and update checks on [`AppHost`].
//!
//! The one-time pad, login URLs, callback URLs, and restore tokens handled here never reach
//! the log or an error message.

use std::fmt;
use std::path::Path;
use std::sync::Arc;

use url::Url;
use zapi::{
    ApiError, ExternalAuthMethod, SsoOtp, ZulipClient, build_sso_login_url, is_zulip_sso_callback,
    parse_sso_callback,
};
use zplatform::updater::{TransportError, UpdateConfig};
use zplatform::{
    PlatformError, RuneUpdater, StoredCredentials, UpdateInfo, Updater, UrlSchemeConsent,
    UrlSchemeConsentStore,
};
use zui::{SsoMethodItem, UpdateInstall, UpdateNotice, UrlSchemeAction, normalize_server_url};

use super::{AppHost, HostEvent, login_error, open_external, send_event};
use crate::update_transport::{ReqwestUpdateTransport, github_release_redirect_hosts};
use crate::url_scheme::{SchemeOwner, UrlSchemeController};
use crate::{UPDATE_CHANNEL, resolve_update_notes_url, validate_realm_url};

/// Hands an `http` or `https` URL to a browser and returns whether that worked. The URL can
/// hold a one-time pad, so implementations must not log it.
pub type UrlOpener = Arc<dyn Fn(&Url) -> bool + Send + Sync>;

const OFFLINE_SSO: &str = "Browser sign-in is not available in this offline preview.";
const NO_SSO_METHODS: &str =
    "This server offers no browser sign-in. Use your email and API key instead.";
const SSO_NOT_ALLOWED: &str = "Allow Piluz to open zulip:// links before signing in this way.";
const SSO_RECHECK: &str = "Check the server again before signing in this way.";
const SSO_BAD_LOGIN_URL: &str = "This server's sign-in link is not safe to open.";
const SSO_NO_BROWSER: &str = "Could not open your browser.";
const SSO_BAD_CALLBACK: &str =
    "The browser's answer did not match this sign-in. Start the sign-in again.";
const SCHEME_UNSUPPORTED: &str =
    "Piluz cannot open zulip:// links on this system. Use your email and API key instead.";
const SCHEME_CLAIM_FAILED: &str = "Could not make Piluz open zulip:// links.";
const SCHEME_SAVE_FAILED: &str = "Could not save your choice, so nothing was changed.";
const SCHEME_RESTORE_FAILED: &str = "Could not give zulip:// links back to the previous app.";
const SCHEME_INTERRUPTED: &str = "Changing the zulip:// link handler was interrupted.";

/// Signed release manifest, set when a release is built. Without it Piluz never checks for
/// updates.
const UPDATE_MANIFEST_URL: Option<&str> = option_env!("PILUZ_UPDATE_MANIFEST_URL");
/// Trusted Ed25519 public keys, separated by commas.
const UPDATE_PUBLIC_KEYS: Option<&str> = option_env!("PILUZ_UPDATE_PUBLIC_KEYS");
/// App and artifact names `.github/workflows/release.yml` signs releases with.
const UPDATE_APP: &str = "piluz";
const UPDATE_ARTIFACT: &str = "desktop";
const UPDATE_STATE_FILE: &str = "update_state.json";

/// A browser sign-in waiting for its `zulip://login` callback. Taken by the first callback
/// that arrives, whether or not it is valid. Dropping it zeroes the one-time pad.
pub(super) struct ActiveSsoAttempt {
    expected_realm: Url,
    otp: SsoOtp,
    method_name: String,
}

impl fmt::Debug for ActiveSsoAttempt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let realm = &self.expected_realm;
        f.debug_struct("ActiveSsoAttempt")
            .field(
                "expected_realm",
                &format_args!(
                    "{}://{}{}",
                    realm.scheme(),
                    realm.host_str().unwrap_or_default(),
                    realm.path()
                ),
            )
            .field("otp", &"[REDACTED]")
            .field("method_name", &self.method_name)
            .finish()
    }
}

/// The server and sign-in methods of the last successful "Check server".
pub(super) struct CheckedSso {
    realm: Url,
    methods: Vec<ExternalAuthMethod>,
}

/// Result of a "Check server" request.
pub(super) struct SsoChecked {
    generation: u64,
    /// The server URL field when the check started, as [`normalize_server_url`] has it.
    requested: String,
    realm: Url,
    result: Result<Vec<ExternalAuthMethod>, String>,
}

/// Result of a change to, or the startup look at, the `zulip://` handler.
pub(super) struct SchemeUpdate {
    opted_in: bool,
    /// Who handles `zulip://` now, when the system said.
    owner: Option<SchemeOwner>,
    message: Option<String>,
}

/// A newer release and whether this copy of Piluz can install it.
pub(super) struct OfferedUpdate {
    info: UpdateInfo,
    can_install: bool,
}

/// Text for a failed "Check server", without URLs or server-chosen secrets.
fn check_error(err: &ApiError) -> String {
    match err {
        ApiError::UnsupportedFeatureLevel { .. } => login_error(err),
        other => zplatform::logging::redact_str(&format!("Could not check this server: {other}")),
    }
}

/// Whether two server URLs name the same realm: equal origins and equal paths up to trailing
/// slashes, as [`parse_sso_callback`] compares them.
fn same_realm(a: &Url, b: &Url) -> bool {
    a.origin() == b.origin() && a.path().trim_end_matches('/') == b.path().trim_end_matches('/')
}

/// The updater settings for a manifest URL and comma-separated public keys, or `None` when
/// either is blank, as it is when a CI job passes an unset variable on.
fn build_update_config(
    manifest_url: &str,
    public_keys: &str,
    data_dir: &Path,
) -> Option<UpdateConfig> {
    let manifest_url = manifest_url.trim();
    let public_keys: Vec<String> = public_keys
        .split(',')
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .map(str::to_owned)
        .collect();
    if manifest_url.is_empty() || public_keys.is_empty() {
        return None;
    }
    Some(UpdateConfig {
        manifest_url: manifest_url.to_owned(),
        current_version: env!("CARGO_PKG_VERSION").to_owned(),
        channel: UPDATE_CHANNEL.to_owned(),
        app_name: UPDATE_APP.to_owned(),
        artifact_name: UPDATE_ARTIFACT.to_owned(),
        public_keys,
        state_path: data_dir.join(UPDATE_STATE_FILE),
        allow_loopback_http: false,
        install_override: None,
    })
}

/// The transport of a shipped build: `https://` only, with redirects followed only between the
/// GitHub release hosts, and only when the manifest is on GitHub.
fn build_update_transport(
    runtime: tokio::runtime::Handle,
    manifest_url: &str,
) -> Result<ReqwestUpdateTransport, TransportError> {
    Ok(ReqwestUpdateTransport::new(runtime, false)?
        .with_redirect_hosts(github_release_redirect_hosts(manifest_url)))
}

fn start_schemes(
    controller: &dyn UrlSchemeController,
    store: Option<&UrlSchemeConsentStore>,
) -> SchemeUpdate {
    if let Err(err) = controller.register_piluz() {
        tracing::warn!(error = %err, "could not register piluz:// links");
    }
    let consent = match store.map(UrlSchemeConsentStore::load) {
        Some(Ok(consent)) => consent,
        Some(Err(err)) => {
            tracing::warn!(error = %err, "could not read the URL scheme choice");
            UrlSchemeConsent::default()
        }
        None => UrlSchemeConsent::default(),
    };
    let owner = controller.zulip_status().ok();
    SchemeUpdate {
        // Another app may have taken zulip:// since the opt-in, and callbacks would go there.
        // An unknown handler counts as another app.
        opted_in: consent.zulip_sso_opt_in && owner == Some(SchemeOwner::ThisApp),
        owner,
        message: None,
    }
}

fn opt_in_zulip(
    controller: &dyn UrlSchemeController,
    store: Option<&UrlSchemeConsentStore>,
) -> SchemeUpdate {
    let failed = |message: &str| SchemeUpdate {
        opted_in: false,
        owner: controller.zulip_status().ok(),
        message: Some(message.to_owned()),
    };
    let claimed = SchemeUpdate {
        opted_in: true,
        owner: Some(SchemeOwner::ThisApp),
        message: None,
    };
    let Some(store) = store else {
        return failed(SCHEME_SAVE_FAILED);
    };
    // Claiming again while Piluz is the handler would replace the token that names the app
    // to restore.
    if store.load().is_ok_and(|c| c.zulip_sso_opt_in)
        && matches!(controller.zulip_status(), Ok(SchemeOwner::ThisApp))
    {
        return claimed;
    }
    let token = match controller.claim_zulip() {
        Ok(token) => token,
        Err(err) => {
            tracing::info!(error = %err, "could not claim zulip:// links");
            return failed(match err {
                PlatformError::Unavailable(_) => SCHEME_UNSUPPORTED,
                _ => SCHEME_CLAIM_FAILED,
            });
        }
    };
    let consent = UrlSchemeConsent {
        zulip_sso_opt_in: true,
        restore_token: Some(token),
    };
    if let Err(err) = store.save(&consent) {
        tracing::warn!(error = %err, "could not save the URL scheme choice");
        if let Err(err) = controller.restore_zulip(consent.restore_token.as_deref()) {
            tracing::warn!(error = %err, "could not give zulip:// links back");
        }
        return failed(SCHEME_SAVE_FAILED);
    }
    claimed
}

fn give_back_zulip(
    controller: &dyn UrlSchemeController,
    store: Option<&UrlSchemeConsentStore>,
) -> SchemeUpdate {
    let consent = store.and_then(|s| s.load().ok()).unwrap_or_default();
    if let Err(err) = controller.restore_zulip(consent.restore_token.as_deref()) {
        tracing::warn!(error = %err, "could not give zulip:// links back");
        let owner = controller.zulip_status().ok();
        return SchemeUpdate {
            opted_in: consent.zulip_sso_opt_in && owner == Some(SchemeOwner::ThisApp),
            owner,
            message: Some(SCHEME_RESTORE_FAILED.to_owned()),
        };
    }
    // The next start corrects a choice that could not be saved: Piluz is not the handler.
    if let Some(Err(err)) = store.map(|s| s.save(&UrlSchemeConsent::default())) {
        tracing::warn!(error = %err, "could not save the URL scheme choice");
    }
    SchemeUpdate {
        opted_in: false,
        owner: controller.zulip_status().ok(),
        message: None,
    }
}

impl AppHost {
    /// Sets the backend for `piluz://` and `zulip://` registration. Without one, the opt-in
    /// reports that it is unsupported.
    pub fn set_url_scheme_controller(&mut self, controller: Arc<dyn UrlSchemeController>) {
        self.url_schemes = Some(controller);
    }

    /// Replaces the OS opener for every URL this host sends to a browser, whatever
    /// [`Self::allow_external_open`] says.
    pub fn set_url_opener(&mut self, opener: UrlOpener) {
        self.url_opener = Some(opener);
    }

    pub(super) fn open_in_browser(&self, url: &Url) -> bool {
        match &self.url_opener {
            Some(open) => open(url),
            None if self.allow_external_open => open_external(url),
            None => {
                tracing::debug!("external links are disabled");
                false
            }
        }
    }

    /// Routes a link the OS opened with the app: a `zulip://login` callback to the browser
    /// sign-in waiting for it, a `piluz://` link to its Conversation, and nothing else.
    /// Returns whether the window has something to show for it.
    pub fn handle_incoming_url(&mut self, raw_url: &str) -> bool {
        if is_zulip_sso_callback(raw_url) {
            return self.finish_sso(raw_url);
        }
        if zplatform::parse_deep_link(raw_url).is_some() {
            return self.handle_deep_link(raw_url);
        }
        tracing::info!("ignored an unknown incoming link");
        false
    }

    /// Whether a browser sign-in waits for its callback.
    pub fn sso_pending(&self) -> bool {
        self.pending_sso.is_some()
    }

    /// Runs the login form's queued browser sign-in and `zulip://` requests.
    pub(super) fn drain_sso(&mut self) -> bool {
        // Each runs every time.
        let cancelled = self.drain_sso_cancel();
        let scheme = self.drain_scheme_action();
        let checked = self.drain_sso_check();
        let started = self.drain_sso_start();
        cancelled || scheme || checked || started
    }

    fn fail_sso(&mut self, reason: impl Into<String>) {
        self.pending_sso = None;
        self.view.login.sso_in_progress = None;
        self.view.login.sso_error = Some(reason.into());
    }

    fn drain_sso_cancel(&mut self) -> bool {
        if !std::mem::take(&mut self.view.pending_sso_cancel) {
            return false;
        }
        self.pending_sso = None;
        // The form sets `sso_in_progress` when it queues a start and clears it on Cancel. A
        // start queued before the Cancel is dropped; one queued after it stands.
        if self.view.login.sso_in_progress.is_none() {
            self.view.pending_sso_start = None;
        } else if self.view.pending_sso_start.is_none() {
            self.view.login.sso_in_progress = None;
        }
        true
    }

    fn drain_sso_check(&mut self) -> bool {
        let Some(check) = self.view.pending_sso_check.take() else {
            return false;
        };
        self.sso_check_generation = self.sso_check_generation.wrapping_add(1);
        self.checked_sso = None;
        // A new check ends a browser sign-in that still waits for its callback.
        self.pending_sso = None;
        self.view.login.sso_in_progress = None;
        let realm = match (validate_realm_url(&check.realm_url), &self.runtime) {
            (Ok(realm), Some(_)) => realm,
            (Ok(_), None) => {
                self.end_sso_check(Some(OFFLINE_SSO.to_owned()));
                return true;
            }
            (Err(reason), _) => {
                self.end_sso_check(Some(reason));
                return true;
            }
        };
        self.view.login.sso_checking = true;
        let generation = self.sso_check_generation;
        let requested = normalize_server_url(&check.realm_url);
        let events = self.events_tx.clone();
        let waker = self.waker.clone();
        if let Some(runtime) = &self.runtime {
            runtime.spawn(async move {
                let result = ZulipClient::fetch_server_settings(&realm)
                    .await
                    .map(|settings| settings.external_authentication_methods)
                    .map_err(|err| check_error(&err));
                send_event(
                    &events,
                    &waker,
                    HostEvent::SsoChecked(SsoChecked {
                        generation,
                        requested,
                        realm,
                        result,
                    }),
                );
            });
        }
        true
    }

    /// Ends a check that found no usable methods.
    fn end_sso_check(&mut self, error: Option<String>) {
        let login = &mut self.view.login;
        login.sso_checking = false;
        login.sso_methods.clear();
        login.sso_checked_url = None;
        login.sso_error = error;
    }

    pub(super) fn on_sso_checked(&mut self, checked: SsoChecked) {
        if checked.generation != self.sso_check_generation {
            return;
        }
        // The user moved on to another server or closed the form meanwhile.
        if !self.view.login.open
            || normalize_server_url(&self.view.login.realm_url.text) != checked.requested
        {
            self.end_sso_check(None);
            return;
        }
        let methods = match checked.result {
            Ok(methods) if methods.is_empty() => {
                self.end_sso_check(Some(NO_SSO_METHODS.to_owned()));
                return;
            }
            Ok(methods) => methods,
            Err(reason) => {
                tracing::info!("server check failed");
                self.end_sso_check(Some(reason));
                return;
            }
        };
        let login = &mut self.view.login;
        login.sso_checking = false;
        login.sso_error = None;
        login.sso_checked_url = Some(checked.requested);
        login.sso_methods = methods
            .iter()
            .map(|m| SsoMethodItem {
                name: m.name.clone(),
                display_name: m.display_name.clone(),
                login_url: m.login_url.clone(),
            })
            .collect();
        self.checked_sso = Some(CheckedSso {
            realm: checked.realm,
            methods,
        });
    }

    fn drain_sso_start(&mut self) -> bool {
        let Some(start) = self.view.pending_sso_start.take() else {
            return false;
        };
        self.pending_sso = None;
        if self.view.login.submitting {
            // A login already runs, and its result closes or updates the form.
            self.view.login.sso_in_progress = None;
            return true;
        }
        if !self.view.login.zulip_scheme_opted_in {
            self.fail_sso(SSO_NOT_ALLOWED);
            return true;
        }
        if self.runtime.is_none() {
            self.fail_sso(OFFLINE_SSO);
            return true;
        }
        let realm = match validate_realm_url(&start.realm_url) {
            Ok(realm) => realm,
            Err(reason) => {
                self.fail_sso(reason);
                return true;
            }
        };
        let method = self
            .checked_sso
            .as_ref()
            .filter(|c| same_realm(&c.realm, &realm))
            .and_then(|c| {
                c.methods
                    .iter()
                    .find(|m| m.name == start.method_name && m.login_url == start.login_url)
            })
            .cloned();
        let Some(method) = method else {
            self.fail_sso(SSO_RECHECK);
            return true;
        };
        let prepared = SsoOtp::generate()
            .and_then(|otp| build_sso_login_url(&realm, &method, &otp).map(|url| (otp, url)));
        let (otp, login_url) = match prepared {
            Ok(pair) => pair,
            Err(err) => {
                tracing::info!(error = %err, "browser sign-in refused");
                self.fail_sso(SSO_BAD_LOGIN_URL);
                return true;
            }
        };
        let attempt = ActiveSsoAttempt {
            expected_realm: realm,
            otp,
            method_name: method.name,
        };
        tracing::info!("browser sign-in started");
        self.pending_sso = Some(attempt);
        self.view.login.sso_in_progress = Some(method.display_name);
        self.view.login.sso_error = None;
        if !self.open_in_browser(&login_url) {
            self.fail_sso(SSO_NO_BROWSER);
        }
        true
    }

    fn finish_sso(&mut self, raw_url: &str) -> bool {
        // A Cancel click the next poll has not seen yet still counts.
        self.drain_sso_cancel();
        // One callback per attempt, so the pad cannot be probed with repeated callbacks.
        let Some(attempt) = self.pending_sso.take() else {
            tracing::info!("ignored a sign-in callback nobody was waiting for");
            return false;
        };
        // The form keeps saying whether it adds an Organization or signs in to a listed one.
        let reauth = self.view.login.reauth;
        self.view.open_login();
        self.view.login.reauth = reauth;
        let callback = match parse_sso_callback(raw_url, &attempt.expected_realm, &attempt.otp) {
            Ok(callback) => callback,
            Err(err) => {
                tracing::info!(error = %err, "sign-in callback refused");
                self.fail_sso(SSO_BAD_CALLBACK);
                return true;
            }
        };
        let creds = StoredCredentials {
            username: callback.email,
            api_key: callback.api_key.expose_secret().to_owned(),
        };
        let login = &mut self.view.login;
        login.sso_in_progress = None;
        login.sso_error = None;
        login.error = None;
        login.submitting = true;
        self.spawn_login(callback.realm_url, creds);
        true
    }

    /// Registers `piluz://` and looks up who handles `zulip://`, in the background. Never
    /// changes the `zulip://` handler. Does nothing in an offline scene or before
    /// [`Self::start_runtime`].
    pub fn start_url_schemes(&mut self) {
        if !self.offline_scene {
            self.run_scheme_job(start_schemes);
        }
    }

    /// Runs `job` on a blocking thread, one at a time. Returns false when there is no
    /// runtime or no backend.
    fn run_scheme_job(
        &mut self,
        job: fn(&dyn UrlSchemeController, Option<&UrlSchemeConsentStore>) -> SchemeUpdate,
    ) -> bool {
        let (Some(runtime), Some(controller)) = (&self.runtime, self.url_schemes.clone()) else {
            return false;
        };
        let store = self.data_dir.as_deref().map(UrlSchemeConsentStore::new);
        let opted_in = self.view.login.zulip_scheme_opted_in;
        let events = self.events_tx.clone();
        let waker = self.waker.clone();
        self.scheme_job_running = true;
        runtime.spawn(async move {
            let done =
                tokio::task::spawn_blocking(move || job(controller.as_ref(), store.as_ref())).await;
            let update = done.unwrap_or_else(|_| SchemeUpdate {
                opted_in,
                owner: None,
                message: Some(SCHEME_INTERRUPTED.to_owned()),
            });
            send_event(&events, &waker, HostEvent::SchemeUpdated(update));
        });
        true
    }

    fn drain_scheme_action(&mut self) -> bool {
        // A request made while another runs waits for its result.
        if self.scheme_job_running {
            return false;
        }
        let Some(action) = self.view.pending_url_scheme_action.take() else {
            return false;
        };
        let started = match action {
            UrlSchemeAction::OptInZulipSso => self.run_scheme_job(opt_in_zulip),
            UrlSchemeAction::RestoreZulipSso => self.run_scheme_job(give_back_zulip),
        };
        self.view.login.zulip_scheme_status = (!started).then(|| SCHEME_UNSUPPORTED.to_owned());
        true
    }

    pub(super) fn on_scheme_updated(&mut self, update: SchemeUpdate) {
        self.scheme_job_running = false;
        let login = &mut self.view.login;
        login.zulip_scheme_opted_in = update.opted_in;
        if let Some(owner) = update.owner {
            login.zulip_scheme_owned_by_other = owner == SchemeOwner::OtherApp;
        }
        login.zulip_scheme_status = update.message;
        if !update.opted_in && self.pending_sso.take().is_some() {
            // Its callback would go to another app.
            self.view.login.sso_in_progress = None;
        }
    }

    /// Sets the update source. There is none by default, so nothing is checked.
    pub fn set_updater(&mut self, updater: Arc<dyn Updater>) {
        self.updater = Some(updater);
    }

    /// Sets up signed update checks when this build names a release manifest and public keys
    /// (`PILUZ_UPDATE_MANIFEST_URL` and `PILUZ_UPDATE_PUBLIC_KEYS` at compile time); a blank
    /// value counts as unset. Needs [`Self::start_runtime`] first.
    pub fn configure_updater_from_build(&mut self) {
        let (Some(manifest_url), Some(keys)) = (UPDATE_MANIFEST_URL, UPDATE_PUBLIC_KEYS) else {
            return;
        };
        let (Some(runtime), Some(data_dir)) = (&self.runtime, &self.data_dir) else {
            return;
        };
        let Some(config) = build_update_config(manifest_url, keys, data_dir) else {
            return;
        };
        let updater = build_update_transport(runtime.handle().clone(), &config.manifest_url)
            .map_err(|e| PlatformError::Backend(e.to_string()))
            .and_then(|transport| RuneUpdater::new(config, Arc::new(transport)));
        match updater {
            Ok(updater) => self.updater = Some(Arc::new(updater)),
            Err(err) => tracing::warn!(error = %err, "update checks are off"),
        }
    }

    /// Asks the updater for a newer release in the background. Does nothing without an
    /// updater or a runtime, in an offline scene, or while a check runs.
    pub fn trigger_update_check(&mut self) {
        let (Some(runtime), Some(updater)) = (&self.runtime, self.updater.clone()) else {
            return;
        };
        if self.offline_scene || self.update_check_running {
            return;
        }
        self.update_check_running = true;
        let events = self.events_tx.clone();
        let waker = self.waker.clone();
        runtime.spawn(async move {
            let done = tokio::task::spawn_blocking(move || {
                let info = updater.check_for_updates().map_err(|e| e.to_string())?;
                Ok(info.map(|info| OfferedUpdate {
                    info,
                    can_install: updater.can_self_update(),
                }))
            })
            .await;
            let result = done.unwrap_or_else(|_| Err("the check was interrupted".to_owned()));
            send_event(&events, &waker, HostEvent::UpdateChecked(result));
        });
    }

    pub(super) fn on_update_checked(&mut self, result: Result<Option<OfferedUpdate>, String>) {
        self.update_check_running = false;
        match result {
            Ok(offer) => {
                tracing::info!(
                    available = offer.is_some(),
                    can_install = offer.as_ref().is_some_and(|o| o.can_install),
                    "checked for updates"
                );
                // An install under way keeps its notice.
                if self.view.available_update.as_ref().is_some_and(|u| {
                    matches!(
                        u.install,
                        UpdateInstall::Downloading
                            | UpdateInstall::Ready
                            | UpdateInstall::Restarting
                    )
                }) {
                    return;
                }
                self.view.available_update = offer.map(|o| UpdateNotice {
                    version: o.info.version,
                    notes_url: o.info.notes_url,
                    install: if o.info.blocked_after_rollback {
                        UpdateInstall::RolledBack
                    } else if o.can_install {
                        UpdateInstall::Available
                    } else {
                        UpdateInstall::Manual
                    },
                });
            }
            Err(reason) => tracing::warn!(error = %reason, "update check failed"),
        }
    }

    /// Downloads the offered release, or restarts into the downloaded one, after a click on the
    /// update notice. Returns whether it started something.
    pub(super) fn drain_install_update(&mut self) -> bool {
        if !std::mem::take(&mut self.view.pending_install_update) {
            return false;
        }
        // An offline scene has no runtime.
        let (Some(runtime), Some(updater)) = (&self.runtime, self.updater.clone()) else {
            return false;
        };
        let Some(notice) = &mut self.view.available_update else {
            return false;
        };
        let restart = match notice.install {
            UpdateInstall::Available | UpdateInstall::Failed => false,
            UpdateInstall::Ready => true,
            UpdateInstall::Manual
            | UpdateInstall::Downloading
            | UpdateInstall::Restarting
            | UpdateInstall::RolledBack => return false,
        };
        notice.install = if restart {
            UpdateInstall::Restarting
        } else {
            UpdateInstall::Downloading
        };
        let events = self.events_tx.clone();
        let waker = self.waker.clone();
        runtime.spawn(async move {
            let interrupted = || PlatformError::Backend("the update was interrupted".to_owned());
            let event = if restart {
                let done = tokio::task::spawn_blocking(move || updater.apply_staged_update());
                HostEvent::UpdateApplied(done.await.unwrap_or_else(|_| Err(interrupted())))
            } else {
                let done = tokio::task::spawn_blocking(move || updater.stage_update());
                HostEvent::UpdateStaged(done.await.unwrap_or_else(|_| Err(interrupted())))
            };
            send_event(&events, &waker, event);
        });
        true
    }

    pub(super) fn on_update_staged(&mut self, result: Result<UpdateInfo, PlatformError>) {
        match result {
            Ok(info) => {
                tracing::info!("an update is ready to install");
                // The release may have changed since the notice was shown.
                self.view.available_update = Some(UpdateNotice {
                    version: info.version,
                    notes_url: info.notes_url,
                    install: UpdateInstall::Ready,
                });
            }
            Err(reason) => self.fail_update(&reason),
        }
    }

    pub(super) fn on_update_applied(&mut self, result: Result<(), PlatformError>) {
        match result {
            Ok(()) => {
                tracing::info!("quitting for an update");
                self.quit_requested = true;
            }
            Err(reason) => self.fail_update(&reason),
        }
    }

    fn fail_update(&mut self, reason: &PlatformError) {
        tracing::warn!(error = %reason, "could not install the update");
        if let Some(notice) = &mut self.view.available_update {
            notice.install = match reason {
                PlatformError::UpdateRolledBack => UpdateInstall::RolledBack,
                _ => UpdateInstall::Failed,
            };
        }
    }

    /// Whether Piluz has to quit now for the update helper to finish. True once.
    pub fn take_quit_request(&mut self) -> bool {
        std::mem::take(&mut self.quit_requested)
    }

    /// Opens the release notes after a click on the update notice.
    pub(super) fn drain_open_update(&mut self) {
        if !std::mem::take(&mut self.view.pending_open_update) {
            return;
        }
        let notes = self
            .view
            .available_update
            .as_ref()
            .and_then(|u| u.notes_url.as_deref());
        let Some(notes) = notes else {
            return;
        };
        match resolve_update_notes_url(notes) {
            Some(url) => {
                self.open_in_browser(&url);
            }
            None => tracing::info!("refused to open an unsafe release notes link"),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    #[test]
    fn attempt_debug_hides_the_pad_and_url_secrets() -> Result<(), Box<dyn std::error::Error>> {
        let attempt = ActiveSsoAttempt {
            expected_realm: Url::parse("https://user:sekret@chat.zune.test/z?q=sekret#sekret")?,
            otp: SsoOtp::from_bytes([0xab; 32]),
            method_name: "github".to_owned(),
        };
        let shown = format!("{attempt:?} {attempt:#?}");
        assert!(shown.contains("https://chat.zune.test/z"), "{shown}");
        assert!(shown.contains("github"), "{shown}");
        for secret in ["sekret", "user", "abab", "171"] {
            assert!(!shown.contains(secret), "{secret} in {shown}");
        }
        Ok(())
    }

    #[test]
    fn blank_update_settings_mean_no_updater() {
        let dir = Path::new("/data");
        let url = "https://updates.piluz.test/latest.json";
        let key = "66".repeat(32);
        for (manifest_url, keys) in [
            ("", ""),
            ("", key.as_str()),
            (" \t\n", key.as_str()),
            (url, ""),
            (url, "  \n"),
            (url, ","),
            (url, " , ,, "),
        ] {
            assert!(
                build_update_config(manifest_url, keys, dir).is_none(),
                "{manifest_url:?} {keys:?}"
            );
        }
    }

    #[test]
    fn update_keys_ignore_spare_commas_and_whitespace() -> Result<(), Box<dyn std::error::Error>> {
        let dir = Path::new("/data");
        let url = "https://updates.piluz.test/latest.json";
        // Any 32 bytes pass as a key here; the first is the Ed25519 base point.
        let (a, b) = (format!("58{}", "66".repeat(31)), "66".repeat(32));
        for (keys, expected) in [
            (a.clone(), vec![a.clone()]),
            (format!("{a},"), vec![a.clone()]),
            (format!(",{a}"), vec![a.clone()]),
            (format!(" {a} ,, {b}\n"), vec![a.clone(), b.clone()]),
        ] {
            let config = build_update_config(&format!(" {url}\n"), &keys, dir)
                .ok_or("spare commas lost the keys")?;
            assert_eq!(config.manifest_url, url);
            assert_eq!(config.public_keys, expected, "{keys:?}");
            assert_eq!(config.state_path, dir.join(UPDATE_STATE_FILE));
            // The channel `--version` prints, which the installer compares.
            assert_eq!(config.channel, UPDATE_CHANNEL);
            assert!(!config.allow_loopback_http);
            // zplatform refuses an empty key, which is what a trailing comma used to produce.
            let runtime = tokio::runtime::Runtime::new()?;
            let transport = ReqwestUpdateTransport::new(runtime.handle().clone(), false)?;
            RuneUpdater::new(config, Arc::new(transport))?;
        }
        Ok(())
    }

    #[test]
    fn only_a_github_manifest_gets_redirect_hosts() -> Result<(), Box<dyn std::error::Error>> {
        let runtime = tokio::runtime::Runtime::new()?;
        for (manifest_url, hosts) in [
            (
                "https://github.com/lautalom/piluz/releases/latest/download/latest.json",
                r#"["github.com", "objects.githubusercontent.com", "release-assets.githubusercontent.com"]"#,
            ),
            ("https://updates.piluz.test/latest.json", "[]"),
        ] {
            let transport = build_update_transport(runtime.handle().clone(), manifest_url)?;
            let shown = format!("{transport:?}");
            assert!(
                shown.contains(&format!("allowed_redirect_hosts: {hosts}")),
                "{manifest_url}: {shown}"
            );
            assert!(shown.contains("allow_loopback_http: false"), "{shown}");
        }
        Ok(())
    }

    #[test]
    fn a_subpath_realm_matches_with_and_without_its_trailing_slash()
    -> Result<(), Box<dyn std::error::Error>> {
        let data = tempfile::tempdir()?;
        let opened = Arc::new(Mutex::new(Vec::new()));
        let mut host = AppHost::new_offline(
            data.path().to_path_buf(),
            Arc::new(zplatform::MemorySecretStore::new()),
        );
        let sink = opened.clone();
        host.set_url_opener(Arc::new(move |url: &Url| {
            sink.lock().is_ok_and(|mut o| {
                o.push(url.path().to_owned());
                true
            })
        }));
        host.start_runtime(None);
        host.view.login.zulip_scheme_opted_in = true;
        let login_url = "/zulip/accounts/login/social/github";
        let bare = "https://chat.example.com/zulip";
        let slash = "https://chat.example.com/zulip/";
        for (checked, started, matches) in [
            (bare, slash, true),
            (slash, bare, true),
            (bare, bare, true),
            (bare, "https://chat.example.com/zulip2/", false),
            (bare, "https://chat.example.com/", false),
            (bare, "https://chat.example.com:8443/zulip/", false),
            (bare, "https://evil.example.com/zulip/", false),
        ] {
            host.checked_sso = Some(CheckedSso {
                realm: Url::parse(checked)?,
                methods: vec![ExternalAuthMethod {
                    name: "github".to_owned(),
                    display_name: "GitHub".to_owned(),
                    display_icon: None,
                    login_url: login_url.to_owned(),
                    signup_url: String::new(),
                }],
            });
            host.view.pending_sso_start = Some(zui::PendingSsoStart {
                realm_url: started.to_owned(),
                method_name: "github".to_owned(),
                login_url: login_url.to_owned(),
            });
            host.poll_once();
            let case = format!("{checked} then {started}");
            assert_eq!(host.sso_pending(), matches, "{case}");
            let error = host.view.login.sso_error.take();
            assert_eq!(
                error.as_deref(),
                (!matches).then_some(SSO_RECHECK),
                "{case}"
            );
        }
        assert_eq!(
            opened.lock().map(|o| o.clone()).unwrap_or_default(),
            vec![login_url; 3]
        );
        Ok(())
    }

    #[test]
    fn stale_closed_or_changed_sso_checks_are_discarded() -> Result<(), Box<dyn std::error::Error>>
    {
        let data = tempfile::tempdir()?;
        let mut host = AppHost::new_offline(
            data.path().to_path_buf(),
            Arc::new(zplatform::MemorySecretStore::new()),
        );
        host.view.login.open = true;
        host.view
            .login
            .realm_url
            .replace_text("https://b.example.com");
        host.view.login.sso_checking = true;
        host.sso_check_generation = 2;

        let methods = vec![ExternalAuthMethod {
            name: "github".to_owned(),
            display_name: "GitHub".to_owned(),
            display_icon: None,
            login_url: "/accounts/login/social/github".to_owned(),
            signup_url: String::new(),
        }];
        host.on_sso_checked(SsoChecked {
            generation: 1,
            requested: normalize_server_url("https://b.example.com"),
            realm: Url::parse("https://b.example.com/")?,
            result: Ok(methods.clone()),
        });
        assert!(host.view.login.sso_checking);
        assert!(host.view.login.sso_methods.is_empty());
        assert!(host.checked_sso.is_none());

        host.on_sso_checked(SsoChecked {
            generation: 2,
            requested: normalize_server_url("https://a.example.com"),
            realm: Url::parse("https://a.example.com/")?,
            result: Ok(methods.clone()),
        });
        assert!(!host.view.login.sso_checking);
        assert!(host.view.login.sso_methods.is_empty());
        assert!(host.view.login.sso_error.is_none());
        assert!(host.checked_sso.is_none());

        host.view.login.open = false;
        host.on_sso_checked(SsoChecked {
            generation: 2,
            requested: normalize_server_url("https://b.example.com"),
            realm: Url::parse("https://b.example.com/")?,
            result: Ok(methods),
        });
        assert!(host.view.login.sso_methods.is_empty());
        assert!(host.view.login.sso_error.is_none());
        assert!(host.checked_sso.is_none());
        Ok(())
    }

    #[test]
    fn losing_zulip_scheme_cancels_in_flight_sso() -> Result<(), Box<dyn std::error::Error>> {
        let data = tempfile::tempdir()?;
        let mut host = AppHost::new_offline(
            data.path().to_path_buf(),
            Arc::new(zplatform::MemorySecretStore::new()),
        );
        host.pending_sso = Some(ActiveSsoAttempt {
            expected_realm: Url::parse("https://chat.example.com/")?,
            otp: SsoOtp::from_bytes([0x11; 32]),
            method_name: "github".to_owned(),
        });
        host.view.login.sso_in_progress = Some("GitHub".to_owned());

        host.on_scheme_updated(SchemeUpdate {
            opted_in: false,
            owner: Some(SchemeOwner::OtherApp),
            message: None,
        });
        assert!(!host.sso_pending());
        assert!(host.view.login.sso_in_progress.is_none());
        assert!(!host.view.login.zulip_scheme_opted_in);
        assert!(host.view.login.zulip_scheme_owned_by_other);
        assert!(!host.handle_incoming_url("zulip://login?otp_encrypted_api_key=00&email=a@b.test"));
        Ok(())
    }

    #[test]
    fn update_check_does_not_overwrite_in_progress_install()
    -> Result<(), Box<dyn std::error::Error>> {
        let data = tempfile::tempdir()?;
        let mut host = AppHost::new_offline(
            data.path().to_path_buf(),
            Arc::new(zplatform::MemorySecretStore::new()),
        );
        let offer = |version: &str| OfferedUpdate {
            info: UpdateInfo {
                version: version.to_owned(),
                notes_url: None,
                blocked_after_rollback: false,
            },
            can_install: true,
        };
        for state in [
            UpdateInstall::Downloading,
            UpdateInstall::Ready,
            UpdateInstall::Restarting,
        ] {
            host.view.available_update = Some(UpdateNotice {
                version: "1.2.0".to_owned(),
                notes_url: None,
                install: state,
            });
            host.update_check_running = true;
            host.on_update_checked(Ok(None));
            assert!(!host.update_check_running);
            assert_eq!(
                host.view
                    .available_update
                    .as_ref()
                    .map(|u| (u.version.as_str(), u.install)),
                Some(("1.2.0", state))
            );
            host.update_check_running = true;
            host.on_update_checked(Ok(Some(offer("2.0.0"))));
            assert!(!host.update_check_running);
            assert_eq!(
                host.view
                    .available_update
                    .as_ref()
                    .map(|u| (u.version.as_str(), u.install)),
                Some(("1.2.0", state))
            );
        }

        host.view.available_update = Some(UpdateNotice {
            version: "1.2.0".to_owned(),
            notes_url: None,
            install: UpdateInstall::Available,
        });
        host.on_update_checked(Ok(Some(offer("2.0.0"))));
        assert_eq!(
            host.view
                .available_update
                .as_ref()
                .map(|u| (u.version.as_str(), u.install)),
            Some(("2.0.0", UpdateInstall::Available))
        );
        Ok(())
    }
}
