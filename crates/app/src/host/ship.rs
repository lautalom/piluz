//! Thin Tokio executor wiring [`crate::sso_controller::SsoController`] and
//! [`crate::update_controller::UpdateController`] onto [`AppHost`].

use std::cell::Cell;
use std::sync::Arc;
use std::time::Instant;

use url::Url;
use zapi::{ZulipClient, is_zulip_sso_callback};
use zmodel::{AvatarUpdateState, OwnUpdateState, UploadState};
use zplatform::{PlatformError, UpdateInfo, Updater, UrlSchemeConsentStore};
use zui::{HostIntent, SsoIntent, UpdateIntent, UpdateProgress, UrlSchemeAction};

use super::{AppHost, HostEvent, current_epoch_ms, open_external, send_event};
use crate::sso_controller::{
    SCHEME_INTERRUPTED, SchemeUpdate, SsoChecked, SsoJob, check_error, execute_scheme_job,
};
use crate::update_controller::{OfferedUpdate, UpdateJob, interrupted, shown_progress};
use crate::url_scheme::UrlSchemeController;

/// Hands an `http` or `https` URL to a browser and returns whether that worked. The URL can
/// hold a one-time pad, so implementations must not log it.
pub type UrlOpener = Arc<dyn Fn(&Url) -> bool + Send + Sync>;

impl AppHost {
    /// Sets the backend for `piluz://` and `zulip://` registration. Without one, the opt-in
    /// reports that it is unsupported.
    pub fn set_url_scheme_controller(&mut self, controller: Arc<dyn UrlSchemeController>) {
        self.sso.set_scheme_controller(controller);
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
        self.sso.is_pending()
    }

    /// Handles one browser sign-in intent in queue order.
    pub(super) fn handle_sso_intent(&mut self, intent: SsoIntent) -> bool {
        let has_runtime = self.runtime.is_some();
        let scheme_opted_in = self.view.shared.zulip_scheme.opted_in;
        let opener = self.url_opener.clone();
        let allow_external = self.allow_external_open;
        let job = self.sso.handle_intent(
            intent,
            has_runtime,
            scheme_opted_in,
            &mut self.view.login,
            |url| match &opener {
                Some(open) => open(url),
                None if allow_external => open_external(url),
                None => {
                    tracing::debug!("external links are disabled");
                    false
                }
            },
        );
        if let Some(job) = job {
            self.run_sso_job(job);
        }
        true
    }

    fn flush_pending_sso_intents(&mut self) {
        let sso = self
            .view
            .take_intents_matching(|i| matches!(i, HostIntent::Sso(_)));
        for intent in sso {
            if let HostIntent::Sso(sso) = intent {
                self.handle_sso_intent(sso);
            }
        }
    }

    pub(super) fn on_sso_checked(&mut self, checked: SsoChecked) {
        self.sso.on_checked(checked, &mut self.view.login);
    }

    fn finish_sso(&mut self, raw_url: &str) -> bool {
        // A Cancel click the next poll has not seen yet still counts.
        self.flush_pending_sso_intents();
        let outcome = self
            .sso
            .finish_callback(raw_url, &mut self.view.login, |l| {
                l.open = true;
            });
        if outcome.changed && self.view.login.open {
            // Ensure focus/overlay invariants from `open_login` apply when opening the form.
            let reauth = self.view.login.reauth;
            self.view.open_login();
            self.view.login.reauth = reauth;
        }
        if let Some(job) = outcome.job {
            self.run_sso_job(job);
        }
        outcome.changed
    }

    /// Registers `piluz://` and looks up who handles `zulip://`, in the background. Never
    /// changes the `zulip://` handler. Does nothing in an offline scene or before
    /// [`Self::start_runtime`].
    pub fn start_url_schemes(&mut self) {
        let job = self.sso.start_url_schemes(
            self.offline_scene,
            self.runtime.is_some(),
            self.view.shared.zulip_scheme.opted_in,
        );
        if let Some(job) = job {
            self.run_sso_job(job);
        }
    }

    pub(super) fn handle_scheme_action(&mut self, action: UrlSchemeAction) -> bool {
        let job = self.sso.handle_scheme_action(
            action,
            self.runtime.is_some(),
            &mut self.view.shared.zulip_scheme,
        );
        if let Some(job) = job {
            self.run_sso_job(job);
        }
        true
    }

    pub(super) fn on_scheme_updated(&mut self, update: SchemeUpdate) {
        self.sso.on_scheme_updated(
            update,
            &mut self.view.shared.zulip_scheme,
            &mut self.view.login,
        );
    }

    fn run_sso_job(&mut self, job: SsoJob) {
        match job {
            SsoJob::FetchServerSettings {
                generation,
                requested,
                realm,
            } => {
                let Some(runtime) = &self.runtime else {
                    return;
                };
                let events = self.events_tx.clone();
                let waker = self.waker.clone();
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
            SsoJob::RunSchemeJob {
                controller,
                kind,
                fallback_opted_in,
            } => {
                let Some(runtime) = &self.runtime else {
                    return;
                };
                let store = self.vault.data_dir().map(UrlSchemeConsentStore::new);
                let events = self.events_tx.clone();
                let waker = self.waker.clone();
                runtime.spawn(async move {
                    let done = tokio::task::spawn_blocking(move || {
                        execute_scheme_job(kind, controller.as_ref(), store.as_ref())
                    })
                    .await;
                    let update = done.unwrap_or_else(|_| SchemeUpdate {
                        opted_in: fallback_opted_in,
                        owner: None,
                        message: Some(SCHEME_INTERRUPTED.to_owned()),
                    });
                    send_event(&events, &waker, HostEvent::SchemeUpdated(update));
                });
            }
            SsoJob::StartLogin { realm_url, creds } => {
                self.spawn_login(realm_url, creds);
            }
        }
    }

    /// Sets the update source. There is none by default, so nothing is checked.
    pub fn set_updater(&mut self, updater: Arc<dyn Updater>) {
        self.updates.set_updater(updater);
    }

    /// Sets up signed update checks when this build names a release manifest and public keys
    /// (`PILUZ_UPDATE_MANIFEST_URL` and `PILUZ_UPDATE_PUBLIC_KEYS` at compile time); a blank
    /// value counts as unset. Needs [`Self::start_runtime`] first.
    pub fn configure_updater_from_build(&mut self) {
        let (Some(runtime), Some(data_dir)) = (&self.runtime, self.vault.data_dir()) else {
            return;
        };
        self.updates
            .configure_from_build(runtime.handle().clone(), data_dir);
    }

    /// Starts looking for releases by itself, as the settings say: whenever 1, 3 or 7 days
    /// have passed since the last check, which can be now, or never.
    pub fn start_update_checks(&mut self) {
        let now = Instant::now();
        self.update_wakeup.take_if_due(now);
        let (_, jobs) = self.updates.start_schedule(
            now,
            current_epoch_ms() / 1000,
            &self.settings,
            self.runtime.is_some(),
            self.offline_scene,
            self.update_wakeup.has_pending(),
            &mut self.view.shared,
        );
        self.run_update_jobs(jobs);
    }

    /// Asks the updater for a newer release in the background, whatever the settings say. Returns
    /// whether a check runs now. None does without an updater or a runtime or in an offline scene.
    pub fn trigger_update_check(&mut self) -> bool {
        let (running, job) = self.updates.trigger_check(
            self.runtime.is_some(),
            self.offline_scene,
            &mut self.view.shared,
        );
        if let Some(job) = job {
            self.run_update_jobs(vec![job]);
        }
        running
    }

    /// Handles one user update button intent.
    pub(super) fn handle_update_intent(&mut self, intent: UpdateIntent) -> bool {
        let (changed, jobs) = self.updates.handle_intent(
            intent,
            self.runtime.is_some(),
            self.offline_scene,
            &mut self.view.shared,
        );
        self.run_update_jobs(jobs);
        changed
    }

    /// Runs periodic update schedule checks and restarts once unfinished work finishes.
    pub(super) fn poll_update_lifecycle(&mut self) -> bool {
        let now = Instant::now();
        self.update_wakeup.take_if_due(now);
        let is_idle = !self.has_unfinished_work();
        let (changed, jobs) = self.updates.poll_lifecycle(
            now,
            current_epoch_ms() / 1000,
            &self.settings,
            self.runtime.is_some(),
            self.offline_scene,
            self.update_wakeup.has_pending(),
            is_idle,
            &mut self.view.shared,
        );
        self.run_update_jobs(jobs);
        changed
    }

    pub(super) fn on_update_checked(&mut self, result: Result<Option<OfferedUpdate>, String>) {
        let jobs = self.updates.on_checked(
            Instant::now(),
            current_epoch_ms() / 1000,
            result,
            &mut self.settings,
            &mut self.view.shared,
        );
        self.run_update_jobs(jobs);
    }

    pub(super) fn on_update_progress(&mut self, attempt: u64, progress: UpdateProgress) -> bool {
        self.updates
            .on_progress(attempt, progress, &mut self.view.shared)
    }

    pub(super) fn on_update_staged(
        &mut self,
        attempt: u64,
        result: Result<UpdateInfo, PlatformError>,
    ) -> bool {
        self.updates
            .on_staged(attempt, result, &mut self.view.shared)
    }

    pub(super) fn on_update_applied(&mut self, result: Result<(), PlatformError>) {
        self.updates.on_applied(result, &mut self.view.shared);
    }

    /// Whether Piluz has to quit now for the update helper to finish. True once.
    pub fn take_quit_request(&mut self) -> bool {
        self.updates.take_quit_request()
    }

    /// Whether a restart now would lose something the user is in the middle of. Drafts are saved,
    /// but an edit of a sent message, a message or a file on its way, a change of the
    /// profile picture, presence or status, and a sign-in are not.
    fn has_unfinished_work(&self) -> bool {
        self.view.login.open
            || self.sso.is_pending()
            || self.view.has_pending_uploads()
            || self.parked_windows().any(|w| w.view.has_pending_uploads())
            || self.app_state.accounts.iter().any(|a| {
                a.editing.is_some()
                    || a.send_state.is_sending()
                    || a.upload_state == UploadState::Uploading
                    || a.avatar_update_state == AvatarUpdateState::Updating
                    || matches!(a.presence_update, OwnUpdateState::Updating(_))
                    || matches!(a.status_update, OwnUpdateState::Updating(_))
            })
    }

    fn run_update_jobs(&mut self, jobs: Vec<UpdateJob>) {
        for job in jobs {
            match job {
                UpdateJob::Check { updater } => {
                    let Some(runtime) = &self.runtime else {
                        continue;
                    };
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
                        let result =
                            done.unwrap_or_else(|_| Err("the check was interrupted".to_owned()));
                        send_event(&events, &waker, HostEvent::UpdateChecked(result));
                    });
                }
                UpdateJob::Stage {
                    updater,
                    attempt,
                    cancel,
                } => {
                    let Some(runtime) = &self.runtime else {
                        continue;
                    };
                    let events = self.events_tx.clone();
                    let waker = self.waker.clone();
                    runtime.spawn(async move {
                        let (progress_events, progress_waker) = (events.clone(), waker.clone());
                        let done = tokio::task::spawn_blocking(move || {
                            let last = Cell::new(UpdateProgress::default());
                            updater.stage_update(&cancel, &|stage| {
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
                }
                UpdateJob::Apply { updater } => {
                    self.remember_place();
                    let Some(runtime) = &self.runtime else {
                        continue;
                    };
                    let events = self.events_tx.clone();
                    let waker = self.waker.clone();
                    runtime.spawn(async move {
                        let done =
                            tokio::task::spawn_blocking(move || updater.apply_staged_update());
                        let result = done.await.unwrap_or_else(|_| Err(interrupted()));
                        send_event(&events, &waker, HostEvent::UpdateApplied(result));
                    });
                }
                UpdateJob::OpenNotesUrl(url) => {
                    self.open_in_browser(&url);
                }
                UpdateJob::SaveRecords => {
                    self.save_records();
                }
                UpdateJob::ArmScheduleTimer { at, delay } => {
                    self.update_wakeup
                        .arm_after(at, delay, self.runtime.as_ref(), &self.waker);
                }
                UpdateJob::CancelScheduleTimer => {
                    self.update_wakeup.cancel();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::Duration;

    use zmodel::{AccountId, AccountState, OwnUpdateError, UserStatus};
    use zplatform::MemoryUpdater;
    use zstore::{AppSettings, UpdateFrequency, UpdateMode};
    use zui::{SettingsChange, UpdateCheck, UpdateInstall};

    use super::*;

    fn offered(version: &str) -> UpdateInfo {
        UpdateInfo {
            version: version.to_owned(),
            notes_url: None,
            blocked_after_rollback: false,
        }
    }

    fn update_host(
        settings: AppSettings,
    ) -> Result<(AppHost, MemoryUpdater, tempfile::TempDir), Box<dyn std::error::Error>> {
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
        Ok((host, updater, data))
    }

    fn wait(host: &mut AppHost, what: &str, done: impl Fn(&AppHost) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            host.poll_once();
            if done(host) {
                return;
            }
            assert!(Instant::now() < deadline, "{what}: timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn a_restart_waits_for_changes_of_presence_and_status() -> Result<(), Box<dyn std::error::Error>>
    {
        let (mut host, _updater, _data) = update_host(AppSettings::default())?;
        let mut acct = AccountState::new(AccountId("a".to_owned()), "https://chat.example.com");
        host.view.login.open = false;
        assert!(!host.has_unfinished_work(), "nothing is under way");

        acct.presence_update = OwnUpdateState::Updating(false);
        host.app_state.accounts = vec![acct];
        assert!(host.has_unfinished_work(), "presence");

        let refused = OwnUpdateError::Request("HTTP 500".to_owned());
        let acct = &mut host.app_state.accounts[0];
        acct.presence_update = OwnUpdateState::Failed(refused);
        acct.status_update = OwnUpdateState::Updating(UserStatus::default());
        assert!(host.has_unfinished_work(), "status");

        host.app_state.accounts[0].status_update = OwnUpdateState::Idle;
        assert!(!host.has_unfinished_work());
        Ok(())
    }

    /// Verifies that settings changes flow from the UI through `UpdateController` to the
    /// persisted settings file and wakeup timer.
    #[test]
    fn settings_changes_drive_update_schedule_and_timer() -> Result<(), Box<dyn std::error::Error>>
    {
        let (mut host, updater, data) = update_host(AppSettings {
            prefs: zstore::UserPreferences {
                update_mode: UpdateMode::Manual,
                ..zstore::UserPreferences::default()
            },
            ..AppSettings::default()
        })?;
        host.start_update_checks();
        assert_eq!(updater.check_count(), 0);
        host.view
            .push_intent(HostIntent::Settings(SettingsChange::AutomaticUpdates(true)));
        host.view
            .push_intent(HostIntent::Settings(SettingsChange::UpdateFrequency(
                UpdateFrequency::ThreeDays,
            )));
        wait(&mut host, "overdue check", |h| {
            h.view.shared.update_check == UpdateCheck::UpToDate
        });
        host.poll_once();
        assert_eq!(updater.check_count(), 1);
        assert!(host.update_wakeup.has_pending());
        host.view
            .push_intent(HostIntent::Settings(SettingsChange::AutomaticUpdates(
                false,
            )));
        host.poll_once();
        assert!(!host.update_wakeup.has_pending());
        let saved = AppSettings::load(data.path())?;
        assert_eq!(saved.prefs.update_mode, UpdateMode::Manual);
        assert_eq!(saved.prefs.update_frequency, UpdateFrequency::ThreeDays);
        assert!(saved.last_update_check_unix.is_some());
        Ok(())
    }

    /// Verifies update intents routed from a secondary Organization window stay in sync with the
    /// main window.
    #[test]
    fn the_update_buttons_work_in_another_window() -> Result<(), Box<dyn std::error::Error>> {
        let (mut host, updater, _data) = update_host(AppSettings::default())?;
        let id = AccountId("acct-1".to_owned());
        host.app_state
            .accounts
            .push(AccountState::new(id.clone(), "https://chat.zune.test/"));
        host.app_state.active_account = Some(id.clone());
        host.view.login.open = false;
        updater.set_update(Some(offered("9.9.9")))?;
        host.trigger_update_check();
        wait(&mut host, "offer", |h| {
            h.view.shared.available_update.is_some()
        });

        let key = crate::window_key(&id);
        host.request_window(&id);
        host.poll_once();
        let shown = |h: &mut AppHost| {
            h.in_window(Some(&key), |w| {
                w.view.shared.available_update.as_ref().map(|u| u.install)
            })
        };
        assert_eq!(shown(&mut host), Some(UpdateInstall::Available));

        updater.set_hold_staging(true);
        host.in_window(Some(&key), |w| {
            w.view
                .push_intent(HostIntent::Update(UpdateIntent::Install));
        });
        host.poll_once();
        assert!(matches!(
            shown(&mut host),
            Some(UpdateInstall::Downloading(_))
        ));
        host.in_window(Some(&key), |w| {
            w.view
                .push_intent(HostIntent::Update(UpdateIntent::CancelDownload));
        });
        assert!(host.poll_once());
        assert_eq!(
            host.view
                .shared
                .available_update
                .as_ref()
                .map(|u| u.install),
            Some(UpdateInstall::Available)
        );
        assert_eq!(shown(&mut host), Some(UpdateInstall::Available));

        if let Some(notice) = &mut host.view.shared.available_update {
            notice.install = UpdateInstall::RestartFailed;
        }
        host.sync_windows();
        assert_eq!(shown(&mut host), Some(UpdateInstall::RestartFailed));
        host.in_window(Some(&key), |w| {
            w.view.dismiss_update_error();
            w.view
                .push_intent(HostIntent::Update(UpdateIntent::DismissError));
        });
        assert!(host.poll_once());
        assert_eq!(
            host.view
                .shared
                .available_update
                .as_ref()
                .map(|u| u.install),
            Some(UpdateInstall::Ready)
        );
        assert_eq!(shown(&mut host), Some(UpdateInstall::Ready));

        host.in_window(Some(&key), |w| {
            w.view
                .push_intent(HostIntent::Update(UpdateIntent::CheckNow));
        });
        host.poll_once();
        assert!(host.updates.is_check_running());
        Ok(())
    }

    /// Verifies `remember_place()` persists the active account before `apply_staged_update()` runs.
    #[test]
    fn the_place_is_saved_before_the_new_version_starts() -> Result<(), Box<dyn std::error::Error>>
    {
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
        let (mut host, updater, data) = update_host(AppSettings::default())?;
        let id = AccountId("acct-1".to_owned());
        host.app_state
            .accounts
            .push(AccountState::new(id.clone(), "https://chat.zune.test/"));
        host.app_state.active_account = Some(id);
        host.view.login.open = false;
        updater.set_update(Some(offered("9.9.9")))?;
        host.trigger_update_check();
        wait(&mut host, "offer", |h| {
            h.view.shared.available_update.is_some()
        });

        let seen = Arc::new(Mutex::new(None));
        host.set_updater(Arc::new(Reader(data.path().to_path_buf(), seen.clone())));
        if let Some(notice) = &mut host.view.shared.available_update {
            notice.install = UpdateInstall::Ready;
        }
        host.view
            .push_intent(HostIntent::Update(UpdateIntent::Install));
        wait(&mut host, "restart", |h| h.updates.is_quit_requested());
        let seen = seen.lock().map_err(|_| "poisoned")?.take();
        let place = seen.and_then(|s| s.last_place).ok_or("no place")?;
        assert_eq!(place.account.as_str(), "acct-1");
        Ok(())
    }
}
