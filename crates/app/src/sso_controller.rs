//! [`SsoController`]: sans-IO state machine for browser SSO sign-in and `zulip://` URL-scheme
//! opt-in.
//!
//! Takes plain inputs and mutates [`LoginFormState`] / [`ZulipSchemeView`] directly, returning
//! typed [`SsoJob`]s for [`crate::AppHost`] to execute on Tokio.
//!
//! The one-time pad, login URLs, callback URLs, and restore tokens handled here never reach
//! the log or an error message.

use std::fmt;
use std::sync::Arc;

use url::Url;
use zapi::{ApiError, ExternalAuthMethod, SsoOtp, build_sso_login_url, parse_sso_callback};
use zplatform::{PlatformError, StoredCredentials, UrlSchemeConsent, UrlSchemeConsentStore};
use zui::{
    LoginFormState, PendingSsoCheck, PendingSsoStart, SsoIntent, SsoMethodItem, UrlSchemeAction,
    ZulipSchemeView, normalize_server_url,
};

use crate::accounts::login_error;
use crate::url_scheme::{SchemeOwner, UrlSchemeController};
use crate::validate_realm_url;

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
pub(crate) const SCHEME_INTERRUPTED: &str = "Changing the zulip:// link handler was interrupted.";

/// A browser sign-in waiting for its `zulip://login` callback. Taken by the first callback
/// that arrives, whether or not it is valid. Dropping it zeroes the one-time pad.
pub(crate) struct ActiveSsoAttempt {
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
struct CheckedSso {
    realm: Url,
    methods: Vec<ExternalAuthMethod>,
}

/// Result of a "Check server" request.
pub(crate) struct SsoChecked {
    pub(crate) generation: u64,
    /// The server URL field when the check started, as [`normalize_server_url`] has it.
    pub(crate) requested: String,
    pub(crate) realm: Url,
    pub(crate) result: Result<Vec<ExternalAuthMethod>, String>,
}

/// Result of a change to, or the startup look at, the `zulip://` handler.
pub(crate) struct SchemeUpdate {
    pub(crate) opted_in: bool,
    /// Who handles `zulip://` now, when the system said.
    pub(crate) owner: Option<SchemeOwner>,
    pub(crate) message: Option<String>,
}

/// Which blocking `zulip://` scheme operation to run off the UI thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SchemeJobKind {
    Startup,
    OptIn,
    Restore,
}

/// Background work requested by [`SsoController`] for [`crate::AppHost`] to run.
pub(crate) enum SsoJob {
    /// Fetch `/server_settings` to discover external authentication methods.
    FetchServerSettings {
        generation: u64,
        requested: String,
        realm: Url,
    },
    /// Run a blocking OS URL-scheme operation.
    RunSchemeJob {
        controller: Arc<dyn UrlSchemeController>,
        kind: SchemeJobKind,
        fallback_opted_in: bool,
    },
    /// Complete sign-in with credentials decrypted from a `zulip://login` callback.
    StartLogin {
        realm_url: Url,
        creds: StoredCredentials,
    },
}

/// Outcome of handling an incoming `zulip://login` callback.
pub(crate) struct CallbackOutcome {
    pub(crate) changed: bool,
    pub(crate) job: Option<SsoJob>,
}

/// Text for a failed "Check server", without URLs or server-chosen secrets.
pub(crate) fn check_error(err: &ApiError) -> String {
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

/// Executes one blocking URL-scheme operation against `controller` and `store`.
pub(crate) fn execute_scheme_job(
    kind: SchemeJobKind,
    controller: &dyn UrlSchemeController,
    store: Option<&UrlSchemeConsentStore>,
) -> SchemeUpdate {
    match kind {
        SchemeJobKind::Startup => start_schemes(controller, store),
        SchemeJobKind::OptIn => opt_in_zulip(controller, store),
        SchemeJobKind::Restore => give_back_zulip(controller, store),
    }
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

/// Sans-IO coordinator for browser SSO discovery, OTP attempts, callback verification, and
/// `zulip://` URL-scheme registration state.
#[derive(Default)]
pub(crate) struct SsoController {
    url_schemes: Option<Arc<dyn UrlSchemeController>>,
    /// A registration job is running; the next one waits for it.
    scheme_job_running: bool,
    /// Counts server checks, so only the newest one's result is applied.
    check_generation: u64,
    checked: Option<CheckedSso>,
    pending: Option<ActiveSsoAttempt>,
}

impl SsoController {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn set_scheme_controller(&mut self, controller: Arc<dyn UrlSchemeController>) {
        self.url_schemes = Some(controller);
    }

    /// Whether a browser sign-in waits for its callback.
    pub(crate) fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// Whether a blocking URL-scheme registration job is currently running.
    pub(crate) fn is_scheme_job_running(&self) -> bool {
        self.scheme_job_running
    }

    /// Clears checked server methods (e.g. when resetting an offline scene).
    pub(crate) fn clear_checked(&mut self) {
        self.checked = None;
    }

    /// Drops any pending SSO attempt when the email form submits a login.
    pub(crate) fn on_email_login_started(&mut self, login: &mut LoginFormState) {
        self.pending = None;
        login.sso_in_progress = None;
    }

    /// Clears SSO state after a sign-in finishes.
    pub(crate) fn on_login_finished(&mut self) {
        self.pending = None;
        self.checked = None;
    }

    /// Clears in-flight state on host shutdown.
    pub(crate) fn on_shutdown(&mut self) {
        self.pending = None;
        self.scheme_job_running = false;
    }

    /// Requests the startup `piluz://` registration and `zulip://` status check.
    pub(crate) fn start_url_schemes(
        &mut self,
        offline_scene: bool,
        has_runtime: bool,
        opted_in: bool,
    ) -> Option<SsoJob> {
        if offline_scene {
            return None;
        }
        self.prepare_scheme_job(SchemeJobKind::Startup, has_runtime, opted_in)
    }

    /// Handles a user opt-in or restore click for `zulip://`.
    pub(crate) fn handle_scheme_action(
        &mut self,
        action: UrlSchemeAction,
        has_runtime: bool,
        scheme: &mut ZulipSchemeView,
    ) -> Option<SsoJob> {
        let kind = match action {
            UrlSchemeAction::OptInZulipSso => SchemeJobKind::OptIn,
            UrlSchemeAction::RestoreZulipSso => SchemeJobKind::Restore,
        };
        let job = self.prepare_scheme_job(kind, has_runtime, scheme.opted_in);
        scheme.status = job.is_none().then(|| SCHEME_UNSUPPORTED.to_owned());
        job
    }

    fn prepare_scheme_job(
        &mut self,
        kind: SchemeJobKind,
        has_runtime: bool,
        fallback_opted_in: bool,
    ) -> Option<SsoJob> {
        if !has_runtime {
            return None;
        }
        let controller = self.url_schemes.clone()?;
        self.scheme_job_running = true;
        Some(SsoJob::RunSchemeJob {
            controller,
            kind,
            fallback_opted_in,
        })
    }

    /// Applies the result of a `zulip://` registration job.
    pub(crate) fn on_scheme_updated(
        &mut self,
        update: SchemeUpdate,
        scheme: &mut ZulipSchemeView,
        login: &mut LoginFormState,
    ) {
        self.scheme_job_running = false;
        scheme.opted_in = update.opted_in;
        if let Some(owner) = update.owner {
            scheme.owned_by_other = owner == SchemeOwner::OtherApp;
        }
        scheme.status = update.message;
        if !update.opted_in && self.pending.take().is_some() {
            // Its callback would go to another app.
            login.sso_in_progress = None;
        }
    }

    /// Handles one browser sign-in intent from the view.
    pub(crate) fn handle_intent(
        &mut self,
        intent: SsoIntent,
        has_runtime: bool,
        scheme_opted_in: bool,
        login: &mut LoginFormState,
        open_browser: impl FnOnce(&Url) -> bool,
    ) -> Option<SsoJob> {
        match intent {
            SsoIntent::Check(check) => self.handle_check(check, has_runtime, login),
            SsoIntent::Start(start) => {
                self.handle_start(start, has_runtime, scheme_opted_in, login, open_browser);
                None
            }
            SsoIntent::Cancel => {
                self.pending = None;
                login.sso_in_progress = None;
                None
            }
        }
    }

    fn fail_sso(&mut self, login: &mut LoginFormState, reason: impl Into<String>) {
        self.pending = None;
        login.sso_in_progress = None;
        login.sso_error = Some(reason.into());
    }

    fn end_check(login: &mut LoginFormState, error: Option<String>) {
        login.sso_checking = false;
        login.sso_methods.clear();
        login.sso_checked_url = None;
        login.sso_error = error;
    }

    fn handle_check(
        &mut self,
        check: PendingSsoCheck,
        has_runtime: bool,
        login: &mut LoginFormState,
    ) -> Option<SsoJob> {
        self.check_generation = self.check_generation.wrapping_add(1);
        self.checked = None;
        // A new check ends a browser sign-in that still waits for its callback.
        self.pending = None;
        login.sso_in_progress = None;
        let realm = match (validate_realm_url(&check.realm_url), has_runtime) {
            (Ok(realm), true) => realm,
            (Ok(_), false) => {
                Self::end_check(login, Some(OFFLINE_SSO.to_owned()));
                return None;
            }
            (Err(reason), _) => {
                Self::end_check(login, Some(reason));
                return None;
            }
        };
        login.sso_checking = true;
        Some(SsoJob::FetchServerSettings {
            generation: self.check_generation,
            requested: normalize_server_url(&check.realm_url),
            realm,
        })
    }

    /// Applies the result of a "Check server" request, discarding stale or superseded answers.
    pub(crate) fn on_checked(&mut self, checked: SsoChecked, login: &mut LoginFormState) {
        if checked.generation != self.check_generation {
            return;
        }
        // The user moved on to another server or closed the form meanwhile.
        if !login.open || normalize_server_url(&login.realm_url.text) != checked.requested {
            Self::end_check(login, None);
            return;
        }
        let methods = match checked.result {
            Ok(methods) if methods.is_empty() => {
                Self::end_check(login, Some(NO_SSO_METHODS.to_owned()));
                return;
            }
            Ok(methods) => methods,
            Err(reason) => {
                tracing::info!("server check failed");
                Self::end_check(login, Some(reason));
                return;
            }
        };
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
        self.checked = Some(CheckedSso {
            realm: checked.realm,
            methods,
        });
    }

    fn handle_start(
        &mut self,
        start: PendingSsoStart,
        has_runtime: bool,
        scheme_opted_in: bool,
        login: &mut LoginFormState,
        open_browser: impl FnOnce(&Url) -> bool,
    ) {
        self.pending = None;
        if login.submitting {
            // A login already runs, and its result closes or updates the form.
            login.sso_in_progress = None;
            return;
        }
        if !scheme_opted_in {
            self.fail_sso(login, SSO_NOT_ALLOWED);
            return;
        }
        if !has_runtime {
            self.fail_sso(login, OFFLINE_SSO);
            return;
        }
        let realm = match validate_realm_url(&start.realm_url) {
            Ok(realm) => realm,
            Err(reason) => {
                self.fail_sso(login, reason);
                return;
            }
        };
        let method = self
            .checked
            .as_ref()
            .filter(|c| same_realm(&c.realm, &realm))
            .and_then(|c| {
                c.methods
                    .iter()
                    .find(|m| m.name == start.method_name && m.login_url == start.login_url)
            })
            .cloned();
        let Some(method) = method else {
            self.fail_sso(login, SSO_RECHECK);
            return;
        };
        let prepared = SsoOtp::generate()
            .and_then(|otp| build_sso_login_url(&realm, &method, &otp).map(|url| (otp, url)));
        let (otp, login_url) = match prepared {
            Ok(pair) => pair,
            Err(err) => {
                tracing::info!(error = %err, "browser sign-in refused");
                self.fail_sso(login, SSO_BAD_LOGIN_URL);
                return;
            }
        };
        let attempt = ActiveSsoAttempt {
            expected_realm: realm,
            otp,
            method_name: method.name,
        };
        tracing::info!("browser sign-in started");
        self.pending = Some(attempt);
        login.sso_in_progress = Some(method.display_name);
        login.sso_error = None;
        if !open_browser(&login_url) {
            self.fail_sso(login, SSO_NO_BROWSER);
        }
    }

    /// Consumes the pending SSO attempt on the first `zulip://login` callback, verifies it, and
    /// returns the login credentials job on success.
    pub(crate) fn finish_callback(
        &mut self,
        raw_url: &str,
        login: &mut LoginFormState,
        open_login: impl FnOnce(&mut LoginFormState),
    ) -> CallbackOutcome {
        // One callback per attempt, so the pad cannot be probed with repeated callbacks.
        let Some(attempt) = self.pending.take() else {
            tracing::info!("ignored a sign-in callback nobody was waiting for");
            return CallbackOutcome {
                changed: false,
                job: None,
            };
        };
        // The form keeps saying whether it adds an Organization or signs in to a listed one.
        let reauth = login.reauth;
        open_login(login);
        login.reauth = reauth;
        let callback = match parse_sso_callback(raw_url, &attempt.expected_realm, &attempt.otp) {
            Ok(callback) => callback,
            Err(err) => {
                tracing::info!(error = %err, "sign-in callback refused");
                self.fail_sso(login, SSO_BAD_CALLBACK);
                return CallbackOutcome {
                    changed: true,
                    job: None,
                };
            }
        };
        let creds = StoredCredentials {
            username: callback.email,
            api_key: callback.api_key.expose_secret().to_owned(),
        };
        login.sso_in_progress = None;
        login.sso_error = None;
        login.error = None;
        login.submitting = true;
        CallbackOutcome {
            changed: true,
            job: Some(SsoJob::StartLogin {
                realm_url: callback.realm_url,
                creds,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn github_method(login_url: &str) -> ExternalAuthMethod {
        ExternalAuthMethod {
            name: "github".to_owned(),
            display_name: "GitHub".to_owned(),
            display_icon: None,
            login_url: login_url.to_owned(),
            signup_url: String::new(),
        }
    }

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
    fn subpath_realm_matches_with_and_without_trailing_slash()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut sso = SsoController::new();
        let mut login = LoginFormState::default();
        let mut opened = Vec::new();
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
            sso.checked = Some(CheckedSso {
                realm: Url::parse(checked)?,
                methods: vec![github_method(login_url)],
            });
            sso.handle_intent(
                SsoIntent::Start(PendingSsoStart {
                    realm_url: started.to_owned(),
                    method_name: "github".to_owned(),
                    login_url: login_url.to_owned(),
                }),
                true,
                true,
                &mut login,
                |url| {
                    opened.push(url.path().to_owned());
                    true
                },
            );
            let case = format!("{checked} then {started}");
            assert_eq!(sso.is_pending(), matches, "{case}");
            let error = login.sso_error.take();
            assert_eq!(
                error.as_deref(),
                (!matches).then_some(SSO_RECHECK),
                "{case}"
            );
        }
        assert_eq!(opened, vec![login_url; 3]);
        Ok(())
    }

    #[test]
    fn stale_closed_or_changed_sso_checks_are_discarded() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut sso = SsoController::new();
        let mut login = LoginFormState {
            open: true,
            ..LoginFormState::default()
        };
        login.realm_url.replace_text("https://b.example.com");
        login.sso_checking = true;
        sso.check_generation = 2;

        let methods = vec![github_method("/accounts/login/social/github")];
        sso.on_checked(
            SsoChecked {
                generation: 1,
                requested: normalize_server_url("https://b.example.com"),
                realm: Url::parse("https://b.example.com/")?,
                result: Ok(methods.clone()),
            },
            &mut login,
        );
        assert!(login.sso_checking);
        assert!(login.sso_methods.is_empty());
        assert!(sso.checked.is_none());

        sso.on_checked(
            SsoChecked {
                generation: 2,
                requested: normalize_server_url("https://a.example.com"),
                realm: Url::parse("https://a.example.com/")?,
                result: Ok(methods.clone()),
            },
            &mut login,
        );
        assert!(!login.sso_checking);
        assert!(login.sso_methods.is_empty());
        assert!(login.sso_error.is_none());
        assert!(sso.checked.is_none());

        login.open = false;
        sso.on_checked(
            SsoChecked {
                generation: 2,
                requested: normalize_server_url("https://b.example.com"),
                realm: Url::parse("https://b.example.com/")?,
                result: Ok(methods),
            },
            &mut login,
        );
        assert!(login.sso_methods.is_empty());
        assert!(login.sso_error.is_none());
        assert!(sso.checked.is_none());
        Ok(())
    }

    #[test]
    fn losing_zulip_scheme_cancels_in_flight_sso() -> Result<(), Box<dyn std::error::Error>> {
        let mut sso = SsoController::new();
        let mut login = LoginFormState {
            sso_in_progress: Some("GitHub".to_owned()),
            ..LoginFormState::default()
        };
        let mut scheme = ZulipSchemeView::default();
        sso.pending = Some(ActiveSsoAttempt {
            expected_realm: Url::parse("https://chat.example.com/")?,
            otp: SsoOtp::from_bytes([0x11; 32]),
            method_name: "github".to_owned(),
        });

        sso.on_scheme_updated(
            SchemeUpdate {
                opted_in: false,
                owner: Some(SchemeOwner::OtherApp),
                message: None,
            },
            &mut scheme,
            &mut login,
        );
        assert!(!sso.is_pending());
        assert!(login.sso_in_progress.is_none());
        assert!(!scheme.opted_in);
        assert!(scheme.owned_by_other);

        let outcome = sso.finish_callback(
            "zulip://login?otp_encrypted_api_key=00&email=a@b.test",
            &mut login,
            |l| l.open = true,
        );
        assert!(!outcome.changed);
        assert!(outcome.job.is_none());
        Ok(())
    }

    #[test]
    fn check_start_and_bad_callback_flow_synchronously() -> Result<(), Box<dyn std::error::Error>> {
        let mut sso = SsoController::new();
        let mut login = LoginFormState {
            open: true,
            reauth: true,
            ..LoginFormState::default()
        };
        login.realm_url.replace_text("https://chat.example.com");

        // Offline check refuses immediately.
        assert!(
            sso.handle_intent(
                SsoIntent::Check(PendingSsoCheck {
                    realm_url: "https://chat.example.com".to_owned(),
                }),
                false,
                true,
                &mut login,
                |_| true,
            )
            .is_none()
        );
        assert_eq!(login.sso_error.as_deref(), Some(OFFLINE_SSO));

        // Online check emits FetchServerSettings.
        let job = sso.handle_intent(
            SsoIntent::Check(PendingSsoCheck {
                realm_url: "https://chat.example.com".to_owned(),
            }),
            true,
            true,
            &mut login,
            |_| true,
        );
        let Some(SsoJob::FetchServerSettings {
            generation,
            requested,
            realm,
        }) = job
        else {
            return Err("expected FetchServerSettings".into());
        };
        assert!(login.sso_checking);
        sso.on_checked(
            SsoChecked {
                generation,
                requested,
                realm,
                result: Ok(vec![github_method("/accounts/login/social/github")]),
            },
            &mut login,
        );
        assert_eq!(login.sso_methods.len(), 1);

        // Start fails if browser opener fails.
        sso.handle_intent(
            SsoIntent::Start(PendingSsoStart {
                realm_url: "https://chat.example.com".to_owned(),
                method_name: "github".to_owned(),
                login_url: "/accounts/login/social/github".to_owned(),
            }),
            true,
            true,
            &mut login,
            |_| false,
        );
        assert!(!sso.is_pending());
        assert_eq!(login.sso_error.as_deref(), Some(SSO_NO_BROWSER));

        // Start succeeds, then a tampered callback consumes the one-time pad and preserves reauth.
        sso.handle_intent(
            SsoIntent::Start(PendingSsoStart {
                realm_url: "https://chat.example.com".to_owned(),
                method_name: "github".to_owned(),
                login_url: "/accounts/login/social/github".to_owned(),
            }),
            true,
            true,
            &mut login,
            |_| true,
        );
        assert!(sso.is_pending());
        let outcome = sso.finish_callback(
            "zulip://login?otp_encrypted_api_key=bad&email=a@b.test",
            &mut login,
            |l| l.open = true,
        );
        assert!(outcome.changed);
        assert!(outcome.job.is_none());
        assert!(!sso.is_pending());
        assert!(login.reauth);
        assert_eq!(login.sso_error.as_deref(), Some(SSO_BAD_CALLBACK));
        Ok(())
    }
}
