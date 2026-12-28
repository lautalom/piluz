//! Browser sign-in, the `zulip://` opt-in, incoming links, and update checks on [`AppHost`].
//!
//! The one-time pad, login URLs, callback URLs, and restore tokens handled here never reach
//! the log or an error message.

use std::cell::Cell;
use std::fmt;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use url::Url;
use zapi::{
    ApiError, ExternalAuthMethod, SsoOtp, ZulipClient, build_sso_login_url, is_zulip_sso_callback,
    parse_sso_callback,
};
use zmodel::{AvatarUpdateState, UploadState};
use zplatform::updater::{TransportError, UpdateConfig};
use zplatform::{
    PlatformError, RuneUpdater, StageCancel, StageProgress, StageStep, StoredCredentials,
    UpdateInfo, Updater, UrlSchemeConsent, UrlSchemeConsentStore,
};
use zui::{
    SsoMethodItem, UpdateCheck, UpdateInstall, UpdateNotice, UpdateProgress, UpdateStep,
    UrlSchemeAction, normalize_server_url,
};

use super::{
    AppHost, HostEvent, WakeupTimer, current_epoch_ms, login_error, open_external, send_event,
};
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
/// How long after a failed check a scheduled one is tried again.
const UPDATE_CHECK_RETRY: Duration = Duration::from_secs(60 * 60);
/// How often, at the least, the time of the next scheduled check is looked at again.
const UPDATE_SCHEDULE_CHECK: Duration = Duration::from_secs(60 * 60);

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

/// A running [`Updater::stage_update`].
pub(super) struct Staging {
    attempt: u64,
    cancel: StageCancel,
}

/// When Piluz looks for a release by itself.
pub(super) struct UpdateSchedule {
    /// Set by [`AppHost::start_update_checks`].
    running: bool,
    /// When a check may follow one that failed.
    retry_at: Option<Instant>,
    wakeup: WakeupTimer<Instant>,
}

impl Default for UpdateSchedule {
    fn default() -> Self {
        Self {
            running: false,
            retry_at: None,
            wakeup: WakeupTimer::new(),
        }
    }
}

impl UpdateSchedule {
    pub(super) fn stop(&mut self) {
        self.running = false;
        self.wakeup.cancel();
    }
}

fn interrupted() -> PlatformError {
    PlatformError::Backend("the update was interrupted".to_owned())
}

/// Only a download has a percent worth showing: unpacking is short, and the check that follows
/// reports none.
fn shown_progress(stage: StageProgress) -> UpdateProgress {
    match stage.step {
        StageStep::Downloading => UpdateProgress {
            step: UpdateStep::Downloading,
            percent: stage.percent(),
        },
        StageStep::Unpacking | StageStep::Verifying => UpdateProgress {
            step: UpdateStep::Preparing,
            percent: None,
        },
    }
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

    /// Starts looking for releases by itself, as the settings say: whenever 1, 3 or 7 days
    /// have passed since the last check, which can be now, or never.
    pub fn start_update_checks(&mut self) {
        self.update_schedule.running = true;
        self.run_update_schedule();
    }

    /// Checks when a check is due, else keeps a timer for it.
    fn run_update_schedule(&mut self) -> bool {
        let now = Instant::now();
        let schedule = &mut self.update_schedule;
        schedule.wakeup.take_if_due(now);
        if !schedule.running || self.update_check_running {
            return false;
        }
        let now_unix = current_epoch_ms() / 1000;
        let Some(secs) = self.settings.secs_until_update_check(now_unix) else {
            schedule.wakeup.cancel();
            return false;
        };
        let retry = schedule
            .retry_at
            .map(|at| at.saturating_duration_since(now));
        let wait = Duration::from_secs(secs).max(retry.unwrap_or_default());
        if wait.is_zero() {
            return self.trigger_update_check();
        }
        if !schedule.wakeup.has_pending() {
            // Capped, because the timer stands still while the computer sleeps.
            let wait = wait.min(UPDATE_SCHEDULE_CHECK);
            schedule
                .wakeup
                .arm_after(now + wait, wait, self.runtime.as_ref(), &self.waker);
        }
        false
    }

    /// Asks the updater for a newer release in the background, whatever the settings say. Returns
    /// whether a check runs now. None does without an updater or a runtime or in an offline scene.
    pub fn trigger_update_check(&mut self) -> bool {
        let (Some(runtime), Some(updater)) = (&self.runtime, self.updater.clone()) else {
            return false;
        };
        if self.offline_scene {
            return false;
        }
        if self.update_check_running {
            return true;
        }
        self.update_check_running = true;
        self.view.update_check = UpdateCheck::Checking;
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
        true
    }

    /// Starts the check that the user asked for or that is due. Returns whether the view changed.
    pub(super) fn drain_update_check(&mut self) -> bool {
        if !std::mem::take(&mut self.view.pending_update_check) {
            return self.run_update_schedule();
        }
        if !self.trigger_update_check() {
            self.view.update_check = UpdateCheck::Unavailable;
        }
        true
    }

    pub(super) fn on_update_checked(&mut self, result: Result<Option<OfferedUpdate>, String>) {
        self.update_check_running = false;
        let offer = match result {
            Ok(offer) => offer,
            Err(reason) => {
                tracing::warn!(error = %reason, "update check failed");
                self.view.update_check = UpdateCheck::Failed;
                self.update_schedule.retry_at = Some(Instant::now() + UPDATE_CHECK_RETRY);
                return;
            }
        };
        tracing::info!(
            available = offer.is_some(),
            can_install = offer.as_ref().is_some_and(|o| o.can_install),
            "checked for updates"
        );
        self.view.update_check = if offer.is_some() {
            UpdateCheck::Idle
        } else {
            UpdateCheck::UpToDate
        };
        self.update_schedule.retry_at = None;
        self.settings.last_update_check_unix = Some(current_epoch_ms() / 1000);
        self.save_records();
        // An install under way keeps its notice.
        if self.view.available_update.as_ref().is_some_and(|u| {
            matches!(
                u.install,
                UpdateInstall::Downloading(_)
                    | UpdateInstall::Ready
                    | UpdateInstall::Restarting
                    | UpdateInstall::RestartFailed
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

    /// Follows clicks on the update notice: downloads the offered release, cancels that, or
    /// restarts into the downloaded one. Also restarts by itself after a download, once nothing
    /// would be lost. Returns whether the view changed.
    pub(super) fn drain_install_update(&mut self) -> bool {
        let mut changed = std::mem::take(&mut self.view.pending_dismiss_update_error);
        if changed {
            self.view.dismiss_update_error();
        }
        if std::mem::take(&mut self.view.pending_cancel_update) && self.cancel_staging() {
            tracing::info!("the update download was cancelled");
            self.set_install(UpdateInstall::Available);
            changed = true;
        }
        if std::mem::take(&mut self.view.pending_install_update) {
            changed |= match self.view.available_update.as_ref().map(|u| u.install) {
                Some(UpdateInstall::Available | UpdateInstall::Failed) => self.stage_update(),
                Some(UpdateInstall::Ready | UpdateInstall::RestartFailed) => {
                    self.restart_into_update()
                }
                _ => false,
            };
        }
        if self.restart_when_idle && !self.has_unfinished_work() {
            changed |= self.restart_into_update();
        }
        changed
    }

    fn set_install(&mut self, install: UpdateInstall) {
        if let Some(notice) = &mut self.view.available_update {
            notice.install = install;
        }
    }

    /// Starts the download. Its steps and its result come back as [`HostEvent`]s.
    fn stage_update(&mut self) -> bool {
        // An offline scene has no runtime.
        let (Some(runtime), Some(updater)) = (&self.runtime, self.updater.clone()) else {
            return false;
        };
        self.staging_attempts += 1;
        let attempt = self.staging_attempts;
        let cancel = StageCancel::new();
        let events = self.events_tx.clone();
        let waker = self.waker.clone();
        let task_cancel = cancel.clone();
        runtime.spawn(async move {
            let (progress_events, progress_waker) = (events.clone(), waker.clone());
            let done = tokio::task::spawn_blocking(move || {
                let last = Cell::new(UpdateProgress::default());
                updater.stage_update(&task_cancel, &|stage| {
                    // Reported for every few kilobytes. The notice shows whole percents.
                    let progress = shown_progress(stage);
                    if last.replace(progress) != progress {
                        let event = HostEvent::UpdateProgress { attempt, progress };
                        send_event(&progress_events, &progress_waker, event);
                    }
                })
            });
            let result = done.await.unwrap_or_else(|_| Err(interrupted()));
            send_event(&events, &waker, HostEvent::UpdateStaged { attempt, result });
        });
        self.staging = Some(Staging { attempt, cancel });
        self.set_install(UpdateInstall::Downloading(UpdateProgress::default()));
        true
    }

    /// Stops the download that runs, if any. What it still reports is ignored.
    pub(super) fn cancel_staging(&mut self) -> bool {
        let staging = self.staging.take();
        if let Some(staging) = &staging {
            staging.cancel.cancel();
        }
        staging.is_some()
    }

    fn is_staging(&self, attempt: u64) -> bool {
        self.staging.as_ref().is_some_and(|s| s.attempt == attempt)
    }

    pub(super) fn on_update_progress(&mut self, attempt: u64, progress: UpdateProgress) -> bool {
        let current = self.is_staging(attempt);
        if current {
            self.set_install(UpdateInstall::Downloading(progress));
        }
        current
    }

    pub(super) fn on_update_staged(
        &mut self,
        attempt: u64,
        result: Result<UpdateInfo, PlatformError>,
    ) -> bool {
        if !self.is_staging(attempt) {
            return false;
        }
        self.staging = None;
        match result {
            Ok(info) => {
                tracing::info!("an update is ready to install");
                // The release may have changed since the notice was shown.
                self.view.available_update = Some(UpdateNotice {
                    version: info.version,
                    notes_url: info.notes_url,
                    install: UpdateInstall::Ready,
                });
                self.restart_when_idle = true;
            }
            Err(reason) => self.fail_update(&reason, UpdateInstall::Failed),
        }
        true
    }

    /// Whether a restart now would lose something the user is in the middle of. Drafts are saved,
    /// but an edit of a sent message, a message or a file on its way, and a sign-in are not.
    fn has_unfinished_work(&self) -> bool {
        self.view.login.open
            || self.pending_sso.is_some()
            || !self.view.pending_uploads.is_empty()
            || self
                .parked_windows()
                .any(|w| !w.view.pending_uploads.is_empty())
            || self.app_state.accounts.iter().any(|a| {
                a.editing.is_some()
                    || a.send_state.is_sending()
                    || a.upload_state == UploadState::Uploading
                    || a.avatar_update_state == AvatarUpdateState::Updating
            })
    }

    /// Saves where the user is and starts the downloaded version, which waits for this one to quit.
    fn restart_into_update(&mut self) -> bool {
        self.restart_when_idle = false;
        if self.runtime.is_none() || self.updater.is_none() {
            return false;
        }
        self.remember_place();
        let (Some(runtime), Some(updater)) = (&self.runtime, self.updater.clone()) else {
            return false;
        };
        let events = self.events_tx.clone();
        let waker = self.waker.clone();
        runtime.spawn(async move {
            let done = tokio::task::spawn_blocking(move || updater.apply_staged_update());
            let result = done.await.unwrap_or_else(|_| Err(interrupted()));
            send_event(&events, &waker, HostEvent::UpdateApplied(result));
        });
        self.set_install(UpdateInstall::Restarting);
        true
    }

    pub(super) fn on_update_applied(&mut self, result: Result<(), PlatformError>) {
        match result {
            Ok(()) => {
                tracing::info!("quitting for an update");
                self.quit_requested = true;
            }
            Err(reason) => {
                let still_staged = self.updater.as_ref().is_some_and(|u| u.has_staged_update());
                let install = if still_staged {
                    UpdateInstall::RestartFailed
                } else {
                    UpdateInstall::Failed
                };
                self.fail_update(&reason, install);
            }
        }
    }

    fn fail_update(&mut self, reason: &PlatformError, install: UpdateInstall) {
        tracing::warn!(error = %reason, "could not install the update");
        self.set_install(match reason {
            PlatformError::UpdateRolledBack => UpdateInstall::RolledBack,
            _ => install,
        });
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

    use zmodel::{AccountId, AccountState};
    use zplatform::MemoryUpdater;
    use zstore::{AppSettings, UpdateFrequency, UpdateMode};
    use zui::SettingsChange;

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
            UpdateInstall::Downloading(UpdateProgress::default()),
            UpdateInstall::Ready,
            UpdateInstall::Restarting,
            UpdateInstall::RestartFailed,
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

    /// A host that is online for the updater only. Checks are off until a test starts them.
    fn update_host(settings: AppSettings) -> Result<UpdateHost, Box<dyn std::error::Error>> {
        let data = tempfile::tempdir()?;
        settings.save(data.path())?;
        let mut host = AppHost::new_offline(
            data.path().to_path_buf(),
            Arc::new(zplatform::MemorySecretStore::new()),
        );
        host.start_runtime(Some(Arc::new(|| {})));
        let updater = MemoryUpdater::new();
        updater.set_can_self_update(true);
        host.set_updater(Arc::new(updater.clone()));
        Ok(UpdateHost {
            host,
            updater,
            data,
        })
    }

    struct UpdateHost {
        host: AppHost,
        updater: MemoryUpdater,
        data: tempfile::TempDir,
    }

    impl UpdateHost {
        fn wait(&mut self, what: &str, done: impl Fn(&AppHost) -> bool) {
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                self.host.poll_once();
                if done(&self.host) {
                    return;
                }
                assert!(Instant::now() < deadline, "{what}: timed out");
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        fn poll_for_a_while(&mut self) {
            for _ in 0..30 {
                self.host.poll_once();
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        fn install(&self) -> Option<UpdateInstall> {
            let update = self.host.view.available_update.as_ref();
            update.map(|u| u.install)
        }

        /// Signs in, offers version 9.9.9, and clicks the notice.
        fn click_install(&mut self) -> Result<(), PlatformError> {
            let id = AccountId("acct-1".to_owned());
            let account = AccountState::new(id.clone(), "https://chat.zune.test/");
            self.host.app_state.accounts.push(account);
            self.host.app_state.active_account = Some(id);
            self.host.view.login.open = false;
            self.updater.set_update(Some(offered("9.9.9")))?;
            self.host.trigger_update_check();
            self.wait("an offer", |h| h.view.available_update.is_some());
            self.host.view.pending_install_update = true;
            Ok(())
        }
    }

    fn offered(version: &str) -> UpdateInfo {
        UpdateInfo {
            version: version.to_owned(),
            notes_url: None,
            blocked_after_rollback: false,
        }
    }

    fn unix_now() -> i64 {
        current_epoch_ms() / 1000
    }

    #[test]
    fn checks_run_as_the_settings_say() -> Result<(), Box<dyn std::error::Error>> {
        const DAY: i64 = 24 * 60 * 60;
        use UpdateFrequency::{OneDay, SevenDays, ThreeDays};
        use UpdateMode::{Automatic, Manual};
        let now = unix_now();
        for (mode, frequency, last, checks) in [
            (Automatic, OneDay, None, 1),
            (Automatic, OneDay, Some(now - DAY / 2), 0),
            (Automatic, OneDay, Some(now - 2 * DAY), 1),
            (Automatic, ThreeDays, None, 1),
            (Automatic, ThreeDays, Some(now - 2 * DAY), 0),
            (Automatic, ThreeDays, Some(now - 4 * DAY), 1),
            (Automatic, SevenDays, None, 1),
            (Automatic, SevenDays, Some(now - 4 * DAY), 0),
            (Automatic, SevenDays, Some(now - 8 * DAY), 1),
            (Manual, OneDay, None, 0),
            (Manual, ThreeDays, Some(now - 4 * DAY), 0),
            (Manual, SevenDays, None, 0),
        ] {
            let what = format!("{mode:?} {frequency:?} {last:?}");
            let mut u = update_host(AppSettings {
                update_mode: mode,
                update_frequency: frequency,
                last_update_check_unix: last,
                ..AppSettings::default()
            })?;
            u.poll_for_a_while();
            assert_eq!(u.updater.check_count(), 0, "{what}: not started");
            u.host.start_update_checks();
            u.wait("the check", |h| !h.update_check_running);
            u.poll_for_a_while();
            assert_eq!(u.updater.check_count(), checks, "{what}");
            // A timer waits for the next one only where there is one.
            let pending = u.host.update_schedule.wakeup.has_pending();
            assert_eq!(pending, mode == Automatic, "{what}");
            let saved = AppSettings::load(u.data.path())?.last_update_check_unix;
            if checks == 0 {
                assert_eq!(saved, last, "{what}");
            } else {
                assert!(saved.is_some_and(|at| at >= now), "{what}: {saved:?}");
            }
        }
        Ok(())
    }

    #[test]
    fn a_change_in_settings_starts_and_stops_the_schedule() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut u = update_host(AppSettings {
            update_mode: UpdateMode::Manual,
            ..AppSettings::default()
        })?;
        assert!(!u.host.view.automatic_updates);
        u.host.start_update_checks();
        u.poll_for_a_while();
        assert_eq!(u.updater.check_count(), 0);
        u.host.view.pending_settings = vec![
            SettingsChange::AutomaticUpdates(true),
            SettingsChange::UpdateFrequency(zui::UpdateFrequency::ThreeDays),
        ];
        u.wait("the overdue check", |h| {
            h.view.update_check == UpdateCheck::UpToDate
        });
        u.poll_for_a_while();
        assert_eq!(u.updater.check_count(), 1);
        assert!(u.host.update_schedule.wakeup.has_pending());
        u.host.view.pending_settings = vec![SettingsChange::AutomaticUpdates(false)];
        u.host.poll_once();
        assert!(!u.host.update_schedule.wakeup.has_pending());
        let saved = AppSettings::load(u.data.path())?;
        assert_eq!(saved.update_mode, UpdateMode::Manual);
        assert_eq!(saved.update_frequency, UpdateFrequency::ThreeDays);
        assert!(saved.last_update_check_unix.is_some());
        Ok(())
    }

    #[test]
    fn a_failed_scheduled_check_is_not_repeated_at_once() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut u = update_host(AppSettings::default())?;
        u.updater.set_fail_checks(true);
        u.host.start_update_checks();
        u.wait("the failure", |h| {
            h.view.update_check == UpdateCheck::Failed
        });
        u.poll_for_a_while();
        assert_eq!(u.updater.check_count(), 1);
        assert!(u.host.update_schedule.wakeup.has_pending());
        assert_eq!(
            AppSettings::load(u.data.path())?.last_update_check_unix,
            None
        );

        u.host.update_schedule.retry_at = Some(Instant::now());
        u.host.update_schedule.wakeup.cancel();
        u.updater.set_fail_checks(false);
        u.wait("the retry", |h| {
            h.view.update_check == UpdateCheck::UpToDate
        });
        assert_eq!(u.updater.check_count(), 2);
        Ok(())
    }

    #[test]
    fn the_check_button_works_in_manual_mode_and_shows_each_outcome()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut u = update_host(AppSettings {
            update_mode: UpdateMode::Manual,
            ..AppSettings::default()
        })?;
        u.host.start_update_checks();
        assert_eq!(u.host.view.update_check, UpdateCheck::Idle);
        let press = |u: &mut UpdateHost| {
            u.host.view.pending_update_check = true;
            assert!(u.host.poll_once(), "drawn again");
            assert_eq!(u.host.view.update_check, UpdateCheck::Checking);
            u.wait("the answer", |h| {
                h.view.update_check != UpdateCheck::Checking
            });
        };
        press(&mut u);
        assert_eq!(u.host.view.update_check, UpdateCheck::UpToDate);
        u.updater.set_fail_checks(true);
        press(&mut u);
        assert_eq!(u.host.view.update_check, UpdateCheck::Failed);
        u.updater.set_fail_checks(false);
        u.updater.set_update(Some(offered("9.9.9")))?;
        press(&mut u);
        assert_eq!(u.host.view.update_check, UpdateCheck::Idle);
        assert_eq!(u.install(), Some(UpdateInstall::Available));
        assert_eq!(u.updater.check_count(), 3);

        // A build without a release manifest.
        u.host.updater = None;
        u.host.view.pending_update_check = true;
        u.host.poll_once();
        assert_eq!(u.host.view.update_check, UpdateCheck::Unavailable);
        Ok(())
    }

    #[test]
    fn a_cancelled_download_restarts_nothing() -> Result<(), Box<dyn std::error::Error>> {
        let mut u = update_host(AppSettings::default())?;
        u.updater.set_hold_staging(true);
        u.updater.set_progress(vec![
            StageProgress {
                step: StageStep::Downloading,
                done: 1,
                total: Some(4),
            },
            StageProgress {
                step: StageStep::Unpacking,
                done: 1,
                total: Some(4),
            },
        ])?;
        u.click_install()?;
        let preparing = UpdateInstall::Downloading(UpdateProgress {
            step: UpdateStep::Preparing,
            percent: None,
        });
        u.wait("the last step", |h| {
            h.view.available_update.as_ref().map(|u| u.install) == Some(preparing)
        });
        let attempt = u.host.staging_attempts;
        u.host.view.pending_cancel_update = true;
        u.host.poll_once();
        assert_eq!(u.install(), Some(UpdateInstall::Available), "at once");
        u.poll_for_a_while();
        assert_eq!(u.install(), Some(UpdateInstall::Available));
        assert_eq!(u.updater.applied_count(), 0);

        // What the cancelled download still says is not taken for the next one's.
        u.host.view.pending_install_update = true;
        u.host.poll_once();
        assert!(
            !u.host
                .on_update_progress(attempt, UpdateProgress::default())
        );
        assert!(!u.host.on_update_staged(attempt, Ok(offered("1.0.0"))));
        assert!(!u.host.restart_when_idle);
        u.updater.set_hold_staging(false);
        u.wait("the restart", |h| h.quit_requested);
        assert_eq!(u.updater.applied_count(), 1);
        Ok(())
    }

    #[test]
    fn the_update_buttons_work_in_another_window() -> Result<(), Box<dyn std::error::Error>> {
        let mut u = update_host(AppSettings::default())?;
        u.click_install()?;
        u.host.view.pending_install_update = false;
        let id = AccountId("acct-1".to_owned());
        let key = crate::window_key(&id);
        u.host.request_window(&id);
        u.host.poll_once();
        let shown = |u: &mut UpdateHost| {
            u.host.in_window(Some(&key), |h| {
                h.view.available_update.as_ref().map(|u| u.install)
            })
        };
        assert_eq!(shown(&mut u), Some(UpdateInstall::Available));

        u.updater.set_hold_staging(true);
        u.host
            .in_window(Some(&key), |h| h.view.pending_install_update = true);
        u.host.poll_once();
        assert!(matches!(shown(&mut u), Some(UpdateInstall::Downloading(_))));
        u.host
            .in_window(Some(&key), |h| h.view.pending_cancel_update = true);
        assert!(u.host.poll_once());
        assert_eq!(u.install(), Some(UpdateInstall::Available));
        assert_eq!(shown(&mut u), Some(UpdateInstall::Available));

        // An error dismissed there does not come back from the main window.
        u.host.set_install(UpdateInstall::RestartFailed);
        u.host.sync_windows();
        assert_eq!(shown(&mut u), Some(UpdateInstall::RestartFailed));
        u.host.in_window(Some(&key), |h| {
            h.view.dismiss_update_error();
            h.view.pending_dismiss_update_error = true;
        });
        assert!(u.host.poll_once());
        assert_eq!(u.install(), Some(UpdateInstall::Ready));
        assert_eq!(shown(&mut u), Some(UpdateInstall::Ready));

        u.host
            .in_window(Some(&key), |h| h.view.pending_update_check = true);
        u.host.poll_once();
        assert!(u.host.update_check_running);
        Ok(())
    }

    #[test]
    fn the_restart_waits_for_unfinished_work() -> Result<(), Box<dyn std::error::Error>> {
        type Change = fn(&mut AppHost);
        let cases: [(&str, Change, Change); 3] = [
            (
                "an upload",
                |h| h.app_state.accounts[0].upload_state = UploadState::Uploading,
                |h| h.app_state.accounts[0].upload_state = UploadState::Idle,
            ),
            (
                "a new profile picture",
                |h| h.app_state.accounts[0].avatar_update_state = AvatarUpdateState::Updating,
                |h| h.app_state.accounts[0].avatar_update_state = AvatarUpdateState::Idle,
            ),
            (
                "a sign-in",
                |h| h.view.login.open = true,
                |h| h.view.login.open = false,
            ),
        ];
        for (what, begin, end) in cases {
            let mut u = update_host(AppSettings::default())?;
            u.click_install()?;
            begin(&mut u.host);
            u.wait("the download", |h| h.restart_when_idle);
            u.poll_for_a_while();
            assert_eq!(u.install(), Some(UpdateInstall::Ready), "{what}");
            assert_eq!(u.updater.applied_count(), 0, "{what}");
            end(&mut u.host);
            u.wait("the restart", |h| h.quit_requested);
            assert_eq!(u.updater.applied_count(), 1, "{what}");
        }
        Ok(())
    }

    #[test]
    fn the_place_is_saved_before_the_new_version_starts() -> Result<(), Box<dyn std::error::Error>>
    {
        /// Reads what is saved when it is applied.
        struct Reader(std::path::PathBuf, Arc<Mutex<Option<AppSettings>>>);
        impl Updater for Reader {
            fn check_for_updates(&self) -> Result<Option<UpdateInfo>, PlatformError> {
                Ok(None)
            }
            fn apply_staged_update(&self) -> Result<(), PlatformError> {
                let saved = AppSettings::load(&self.0).ok();
                *self.1.lock().map_err(|_| PlatformError::Poisoned)? = saved;
                Ok(())
            }
        }
        let mut u = update_host(AppSettings::default())?;
        u.click_install()?;
        u.host.view.pending_install_update = false;
        let seen = Arc::new(Mutex::new(None));
        u.host.updater = Some(Arc::new(Reader(u.data.path().to_path_buf(), seen.clone())));
        u.host.set_install(UpdateInstall::Ready);
        u.host.view.pending_install_update = true;
        u.wait("the restart", |h| h.quit_requested);
        let seen = seen.lock().map_err(|_| "poisoned")?.take();
        let place = seen.and_then(|s| s.last_place).ok_or("no place")?;
        assert_eq!(place.account.as_str(), "acct-1");
        Ok(())
    }
}
