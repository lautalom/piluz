//! [`UpdateController`]: sans-IO state machine for scheduled/manual update checks, staging
//! downloads, idle-gated restarts, and release notes links.
//!
//! Takes explicit clocks (`Instant` + Unix seconds), `is_idle: bool`, intents, and background job
//! results; mutates [`SharedWindowState`] and [`AppSettings`]; and returns typed [`UpdateJob`]s
//! for [`crate::AppHost`] to execute on Tokio.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use url::Url;
use zplatform::updater::{TransportError, UpdateConfig};
use zplatform::{
    PlatformError, RuneUpdater, StageCancel, StageProgress, StageStep, UpdateInfo, Updater,
};
use zstore::AppSettings;
use zui::{
    SharedWindowState, UpdateCheck, UpdateInstall, UpdateIntent, UpdateNotice, UpdateProgress,
    UpdateStep,
};

use crate::update_transport::{ReqwestUpdateTransport, github_release_redirect_hosts};
use crate::{UPDATE_CHANNEL, resolve_update_notes_url};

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

/// A newer release and whether this copy of Piluz can install it.
pub(crate) struct OfferedUpdate {
    pub(crate) info: UpdateInfo,
    pub(crate) can_install: bool,
}

/// A running [`Updater::stage_update`].
struct Staging {
    attempt: u64,
    cancel: StageCancel,
}

/// Side effects requested by [`UpdateController`] for [`crate::AppHost`] to execute.
pub(crate) enum UpdateJob {
    /// Run `updater.check_for_updates()` off the UI thread.
    Check { updater: Arc<dyn Updater> },
    /// Run `updater.stage_update(...)` off the UI thread.
    Stage {
        updater: Arc<dyn Updater>,
        attempt: u64,
        cancel: StageCancel,
    },
    /// Save the user's open place, then run `updater.apply_staged_update()` off the UI thread.
    Apply { updater: Arc<dyn Updater> },
    /// Open a verified release-notes URL in the browser.
    OpenNotesUrl(Url),
    /// Persist `last_update_check_unix` in `settings.json`.
    SaveRecords,
    /// Arm the schedule wakeup timer.
    ArmScheduleTimer { at: Instant, delay: Duration },
    /// Cancel any pending schedule wakeup timer.
    CancelScheduleTimer,
}

pub(crate) fn interrupted() -> PlatformError {
    PlatformError::Backend("the update was interrupted".to_owned())
}

/// Only a download has a percent worth showing: unpacking is short, and the check that follows
/// reports none.
pub(crate) fn shown_progress(stage: StageProgress) -> UpdateProgress {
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

/// Sans-IO coordinator for automatic/manual update checks, staging downloads, and idle restarts.
#[derive(Default)]
pub(crate) struct UpdateController {
    updater: Option<Arc<dyn Updater>>,
    check_running: bool,
    schedule_running: bool,
    /// When a check may follow one that failed.
    retry_at: Option<Instant>,
    /// The download of an update that is running and was not cancelled.
    staging: Option<Staging>,
    staging_attempts: u64,
    /// An update was just made ready, and Piluz restarts into it once nothing would be lost.
    restart_when_idle: bool,
    /// The update helper is waiting for Piluz to exit.
    quit_requested: bool,
}

impl UpdateController {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn has_updater(&self) -> bool {
        self.updater.is_some()
    }

    pub(crate) fn set_updater(&mut self, updater: Arc<dyn Updater>) {
        self.updater = Some(updater);
    }

    /// Sets up signed update checks when this build names a release manifest and public keys.
    pub(crate) fn configure_from_build(
        &mut self,
        runtime: tokio::runtime::Handle,
        data_dir: &Path,
    ) {
        let (Some(manifest_url), Some(keys)) = (UPDATE_MANIFEST_URL, UPDATE_PUBLIC_KEYS) else {
            return;
        };
        let Some(config) = build_update_config(manifest_url, keys, data_dir) else {
            return;
        };
        let updater = build_update_transport(runtime, &config.manifest_url)
            .map_err(|e| PlatformError::Backend(e.to_string()))
            .and_then(|transport| RuneUpdater::new(config, Arc::new(transport)));
        match updater {
            Ok(updater) => self.updater = Some(Arc::new(updater)),
            Err(err) => tracing::warn!(error = %err, "update checks are off"),
        }
    }

    /// Starts automatic scheduled checks and immediately evaluates whether a check is due.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start_schedule(
        &mut self,
        now: Instant,
        now_unix: i64,
        settings: &AppSettings,
        has_runtime: bool,
        offline_scene: bool,
        timer_pending: bool,
        shared: &mut SharedWindowState,
    ) -> (bool, Vec<UpdateJob>) {
        self.schedule_running = true;
        self.evaluate_schedule(
            now,
            now_unix,
            settings,
            has_runtime,
            offline_scene,
            timer_pending,
            shared,
        )
    }

    /// Evaluates the periodic schedule and restarts once unfinished work finishes.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn poll_lifecycle(
        &mut self,
        now: Instant,
        now_unix: i64,
        settings: &AppSettings,
        has_runtime: bool,
        offline_scene: bool,
        timer_pending: bool,
        is_idle: bool,
        shared: &mut SharedWindowState,
    ) -> (bool, Vec<UpdateJob>) {
        let (mut changed, mut jobs) = self.evaluate_schedule(
            now,
            now_unix,
            settings,
            has_runtime,
            offline_scene,
            timer_pending,
            shared,
        );
        if self.restart_when_idle && is_idle {
            let (restarted, job) = self.restart_into_update(has_runtime, shared);
            changed |= restarted;
            if let Some(job) = job {
                jobs.push(job);
            }
        }
        (changed, jobs)
    }

    #[allow(clippy::too_many_arguments)]
    fn evaluate_schedule(
        &mut self,
        now: Instant,
        now_unix: i64,
        settings: &AppSettings,
        has_runtime: bool,
        offline_scene: bool,
        timer_pending: bool,
        shared: &mut SharedWindowState,
    ) -> (bool, Vec<UpdateJob>) {
        if !self.schedule_running || self.check_running {
            return (false, Vec::new());
        }
        let Some(secs) = settings.secs_until_update_check(now_unix) else {
            return (false, vec![UpdateJob::CancelScheduleTimer]);
        };
        let retry = self.retry_at.map(|at| at.saturating_duration_since(now));
        let wait = Duration::from_secs(secs).max(retry.unwrap_or_default());
        if wait.is_zero() {
            let (started, job) = self.trigger_check(has_runtime, offline_scene, shared);
            return (started, job.into_iter().collect());
        }
        if !timer_pending {
            // Capped, because the timer stands still while the computer sleeps.
            let wait = wait.min(UPDATE_SCHEDULE_CHECK);
            return (
                false,
                vec![UpdateJob::ArmScheduleTimer {
                    at: now + wait,
                    delay: wait,
                }],
            );
        }
        (false, Vec::new())
    }

    /// Starts an update check if an updater and runtime are available and not in an offline scene.
    /// Returns `(running, optional_job)` where `running` is true if a check is already running or
    /// just started.
    pub(crate) fn trigger_check(
        &mut self,
        has_runtime: bool,
        offline_scene: bool,
        shared: &mut SharedWindowState,
    ) -> (bool, Option<UpdateJob>) {
        if !has_runtime || offline_scene {
            return (false, None);
        }
        let Some(updater) = self.updater.clone() else {
            return (false, None);
        };
        if self.check_running {
            return (true, None);
        }
        self.check_running = true;
        shared.update_check = UpdateCheck::Checking;
        (true, Some(UpdateJob::Check { updater }))
    }

    /// Handles one user update button intent.
    pub(crate) fn handle_intent(
        &mut self,
        intent: UpdateIntent,
        has_runtime: bool,
        offline_scene: bool,
        shared: &mut SharedWindowState,
    ) -> (bool, Vec<UpdateJob>) {
        match intent {
            UpdateIntent::OpenNotes => {
                let job = shared
                    .available_update
                    .as_ref()
                    .and_then(|u| u.notes_url.as_deref())
                    .and_then(|notes| match resolve_update_notes_url(notes) {
                        Some(url) => Some(UpdateJob::OpenNotesUrl(url)),
                        None => {
                            tracing::info!("refused to open an unsafe release notes link");
                            None
                        }
                    });
                (false, job.into_iter().collect())
            }
            UpdateIntent::Install => match shared.available_update.as_ref().map(|u| u.install) {
                Some(UpdateInstall::Available | UpdateInstall::Failed) => {
                    let (changed, job) = self.stage_update(has_runtime, shared);
                    (changed, job.into_iter().collect())
                }
                Some(UpdateInstall::Ready | UpdateInstall::RestartFailed) => {
                    let (changed, job) = self.restart_into_update(has_runtime, shared);
                    (changed, job.into_iter().collect())
                }
                _ => (false, Vec::new()),
            },
            UpdateIntent::CancelDownload => {
                if self.cancel_staging() {
                    tracing::info!("the update download was cancelled");
                    Self::set_install(shared, UpdateInstall::Available);
                    (true, Vec::new())
                } else {
                    (false, Vec::new())
                }
            }
            UpdateIntent::DismissError => {
                if let Some(notice) = &mut shared.available_update {
                    match notice.install {
                        UpdateInstall::Failed => notice.install = UpdateInstall::Available,
                        UpdateInstall::RestartFailed => notice.install = UpdateInstall::Ready,
                        _ => {}
                    }
                }
                (true, Vec::new())
            }
            UpdateIntent::CheckNow => {
                let (running, job) = self.trigger_check(has_runtime, offline_scene, shared);
                if !running {
                    shared.update_check = UpdateCheck::Unavailable;
                }
                (true, job.into_iter().collect())
            }
        }
    }

    /// Applies the result of a completed update check.
    pub(crate) fn on_checked(
        &mut self,
        now: Instant,
        now_unix: i64,
        result: Result<Option<OfferedUpdate>, String>,
        settings: &mut AppSettings,
        shared: &mut SharedWindowState,
    ) -> Vec<UpdateJob> {
        self.check_running = false;
        let offer = match result {
            Ok(offer) => offer,
            Err(reason) => {
                tracing::warn!(error = %reason, "update check failed");
                shared.update_check = UpdateCheck::Failed;
                self.retry_at = Some(now + UPDATE_CHECK_RETRY);
                return Vec::new();
            }
        };
        tracing::info!(
            available = offer.is_some(),
            can_install = offer.as_ref().is_some_and(|o| o.can_install),
            "checked for updates"
        );
        shared.update_check = if offer.is_some() {
            UpdateCheck::Idle
        } else {
            UpdateCheck::UpToDate
        };
        self.retry_at = None;
        settings.last_update_check_unix = Some(now_unix);
        // An install under way keeps its notice.
        if shared.available_update.as_ref().is_some_and(|u| {
            matches!(
                u.install,
                UpdateInstall::Downloading(_)
                    | UpdateInstall::Ready
                    | UpdateInstall::Restarting
                    | UpdateInstall::RestartFailed
            )
        }) {
            return vec![UpdateJob::SaveRecords];
        }
        shared.available_update = offer.map(|o| UpdateNotice {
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
        vec![UpdateJob::SaveRecords]
    }

    fn set_install(shared: &mut SharedWindowState, install: UpdateInstall) {
        if let Some(notice) = &mut shared.available_update {
            notice.install = install;
        }
    }

    fn stage_update(
        &mut self,
        has_runtime: bool,
        shared: &mut SharedWindowState,
    ) -> (bool, Option<UpdateJob>) {
        if !has_runtime {
            return (false, None);
        }
        let Some(updater) = self.updater.clone() else {
            return (false, None);
        };
        self.staging_attempts += 1;
        let attempt = self.staging_attempts;
        let cancel = StageCancel::new();
        self.staging = Some(Staging {
            attempt,
            cancel: cancel.clone(),
        });
        Self::set_install(
            shared,
            UpdateInstall::Downloading(UpdateProgress::default()),
        );
        (
            true,
            Some(UpdateJob::Stage {
                updater,
                attempt,
                cancel,
            }),
        )
    }

    /// Stops the download that runs, if any. What it still reports is ignored.
    pub(crate) fn cancel_staging(&mut self) -> bool {
        let staging = self.staging.take();
        if let Some(staging) = &staging {
            staging.cancel.cancel();
        }
        staging.is_some()
    }

    fn is_staging(&self, attempt: u64) -> bool {
        self.staging.as_ref().is_some_and(|s| s.attempt == attempt)
    }

    pub(crate) fn on_progress(
        &mut self,
        attempt: u64,
        progress: UpdateProgress,
        shared: &mut SharedWindowState,
    ) -> bool {
        let current = self.is_staging(attempt);
        if current {
            Self::set_install(shared, UpdateInstall::Downloading(progress));
        }
        current
    }

    pub(crate) fn on_staged(
        &mut self,
        attempt: u64,
        result: Result<UpdateInfo, PlatformError>,
        shared: &mut SharedWindowState,
    ) -> bool {
        if !self.is_staging(attempt) {
            return false;
        }
        self.staging = None;
        match result {
            Ok(info) => {
                tracing::info!("an update is ready to install");
                // The release may have changed since the notice was shown.
                shared.available_update = Some(UpdateNotice {
                    version: info.version,
                    notes_url: info.notes_url,
                    install: UpdateInstall::Ready,
                });
                self.restart_when_idle = true;
            }
            Err(reason) => Self::fail_update(shared, &reason, UpdateInstall::Failed),
        }
        true
    }

    fn restart_into_update(
        &mut self,
        has_runtime: bool,
        shared: &mut SharedWindowState,
    ) -> (bool, Option<UpdateJob>) {
        self.restart_when_idle = false;
        if !has_runtime {
            return (false, None);
        }
        let Some(updater) = self.updater.clone() else {
            return (false, None);
        };
        Self::set_install(shared, UpdateInstall::Restarting);
        (true, Some(UpdateJob::Apply { updater }))
    }

    pub(crate) fn on_applied(
        &mut self,
        result: Result<(), PlatformError>,
        shared: &mut SharedWindowState,
    ) {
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
                Self::fail_update(shared, &reason, install);
            }
        }
    }

    fn fail_update(shared: &mut SharedWindowState, reason: &PlatformError, install: UpdateInstall) {
        tracing::warn!(error = %reason, "could not install the update");
        Self::set_install(
            shared,
            match reason {
                PlatformError::UpdateRolledBack => UpdateInstall::RolledBack,
                _ => install,
            },
        );
    }

    /// Whether Piluz has to quit now for the update helper to finish. True once.
    pub(crate) fn take_quit_request(&mut self) -> bool {
        std::mem::take(&mut self.quit_requested)
    }

    /// Stops schedule, staging, and idle-restart state on host shutdown.
    pub(crate) fn on_shutdown(&mut self) {
        self.cancel_staging();
        self.restart_when_idle = false;
        self.schedule_running = false;
        self.check_running = false;
    }

    #[cfg(test)]
    pub(crate) fn is_check_running(&self) -> bool {
        self.check_running
    }

    #[cfg(test)]
    pub(crate) fn is_quit_requested(&self) -> bool {
        self.quit_requested
    }
}

#[cfg(test)]
mod tests {
    use zplatform::MemoryUpdater;
    use zstore::{UpdateFrequency, UpdateMode};

    use super::*;

    fn offered(version: &str) -> UpdateInfo {
        UpdateInfo {
            version: version.to_owned(),
            notes_url: None,
            blocked_after_rollback: false,
        }
    }

    fn offer(version: &str) -> OfferedUpdate {
        OfferedUpdate {
            info: offered(version),
            can_install: true,
        }
    }

    fn controller_with_updater() -> UpdateController {
        let mut ctrl = UpdateController::new();
        let updater = MemoryUpdater::new();
        updater.set_can_self_update(true);
        ctrl.set_updater(Arc::new(updater));
        ctrl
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
            assert_eq!(config.channel, UPDATE_CHANNEL);
            assert!(!config.allow_loopback_http);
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
    fn checks_run_as_the_settings_say_synchronously() {
        const DAY: i64 = 24 * 60 * 60;
        use UpdateFrequency::{OneDay, SevenDays, ThreeDays};
        use UpdateMode::{Automatic, Manual};

        let now = Instant::now();
        let now_unix = 1_750_000_000i64;
        for (mode, frequency, last, should_check) in [
            (Automatic, OneDay, None, true),
            (Automatic, OneDay, Some(now_unix - DAY / 2), false),
            (Automatic, OneDay, Some(now_unix - 2 * DAY), true),
            (Automatic, ThreeDays, None, true),
            (Automatic, ThreeDays, Some(now_unix - 2 * DAY), false),
            (Automatic, ThreeDays, Some(now_unix - 4 * DAY), true),
            (Automatic, SevenDays, None, true),
            (Automatic, SevenDays, Some(now_unix - 4 * DAY), false),
            (Automatic, SevenDays, Some(now_unix - 8 * DAY), true),
            (Manual, OneDay, None, false),
            (Manual, ThreeDays, Some(now_unix - 4 * DAY), false),
            (Manual, SevenDays, None, false),
        ] {
            let what = format!("{mode:?} {frequency:?} {last:?}");
            let mut ctrl = controller_with_updater();
            let mut shared = SharedWindowState::default();
            let mut settings = AppSettings {
                prefs: zstore::UserPreferences {
                    update_mode: mode,
                    update_frequency: frequency,
                    ..zstore::UserPreferences::default()
                },
                last_update_check_unix: last,
                ..AppSettings::default()
            };
            // Not started yet.
            let (_, jobs) = ctrl.poll_lifecycle(
                now,
                now_unix,
                &settings,
                true,
                false,
                false,
                true,
                &mut shared,
            );
            assert!(jobs.is_empty(), "{what}: not started");

            let (started, jobs) =
                ctrl.start_schedule(now, now_unix, &settings, true, false, false, &mut shared);
            assert_eq!(started, should_check, "{what}");
            assert_eq!(
                jobs.iter().any(|j| matches!(j, UpdateJob::Check { .. })),
                should_check,
                "{what}"
            );
            if should_check {
                let save_jobs =
                    ctrl.on_checked(now, now_unix, Ok(None), &mut settings, &mut shared);
                assert!(
                    save_jobs
                        .iter()
                        .any(|j| matches!(j, UpdateJob::SaveRecords))
                );
                assert_eq!(settings.last_update_check_unix, Some(now_unix));
                // After completing, next poll arms a timer for Automatic.
                let (_, next_jobs) = ctrl.poll_lifecycle(
                    now,
                    now_unix,
                    &settings,
                    true,
                    false,
                    false,
                    true,
                    &mut shared,
                );
                assert!(
                    next_jobs
                        .iter()
                        .any(|j| matches!(j, UpdateJob::ArmScheduleTimer { .. })),
                    "{what}"
                );
            } else if mode == Automatic {
                assert!(
                    jobs.iter()
                        .any(|j| matches!(j, UpdateJob::ArmScheduleTimer { .. })),
                    "{what}"
                );
            } else {
                assert!(
                    jobs.iter()
                        .any(|j| matches!(j, UpdateJob::CancelScheduleTimer)),
                    "{what}"
                );
            }
        }
    }

    #[test]
    fn failed_scheduled_check_backs_off_until_retry_time() {
        let now = Instant::now();
        let now_unix = 1_750_000_000i64;
        let mut ctrl = controller_with_updater();
        let mut shared = SharedWindowState::default();
        let mut settings = AppSettings::default();

        let (started, jobs) =
            ctrl.start_schedule(now, now_unix, &settings, true, false, false, &mut shared);
        assert!(started);
        assert!(matches!(jobs.as_slice(), [UpdateJob::Check { .. }]));

        let save_jobs = ctrl.on_checked(
            now,
            now_unix,
            Err("network down".to_owned()),
            &mut settings,
            &mut shared,
        );
        assert!(save_jobs.is_empty());
        assert_eq!(shared.update_check, UpdateCheck::Failed);
        assert_eq!(settings.last_update_check_unix, None);

        // Before UPDATE_CHECK_RETRY, polling arms a timer instead of checking again.
        let (started, jobs) = ctrl.poll_lifecycle(
            now + Duration::from_secs(60),
            now_unix + 60,
            &settings,
            true,
            false,
            false,
            true,
            &mut shared,
        );
        assert!(!started);
        assert!(matches!(
            jobs.as_slice(),
            [UpdateJob::ArmScheduleTimer { .. }]
        ));

        // Once retry_at passes, polling starts the retry check.
        let (started, jobs) = ctrl.poll_lifecycle(
            now + UPDATE_CHECK_RETRY,
            now_unix + 3600,
            &settings,
            true,
            false,
            false,
            true,
            &mut shared,
        );
        assert!(started);
        assert!(matches!(jobs.as_slice(), [UpdateJob::Check { .. }]));
    }

    #[test]
    fn update_check_does_not_overwrite_in_progress_install() {
        let now = Instant::now();
        let now_unix = 1_750_000_000i64;
        let mut ctrl = controller_with_updater();
        let mut settings = AppSettings::default();
        let mut shared = SharedWindowState::default();

        for state in [
            UpdateInstall::Downloading(UpdateProgress::default()),
            UpdateInstall::Ready,
            UpdateInstall::Restarting,
            UpdateInstall::RestartFailed,
        ] {
            shared.available_update = Some(UpdateNotice {
                version: "1.2.0".to_owned(),
                notes_url: None,
                install: state,
            });
            ctrl.check_running = true;
            ctrl.on_checked(now, now_unix, Ok(None), &mut settings, &mut shared);
            assert!(!ctrl.check_running);
            assert_eq!(
                shared
                    .available_update
                    .as_ref()
                    .map(|u| (u.version.as_str(), u.install)),
                Some(("1.2.0", state))
            );
            ctrl.check_running = true;
            ctrl.on_checked(
                now,
                now_unix,
                Ok(Some(offer("2.0.0"))),
                &mut settings,
                &mut shared,
            );
            assert!(!ctrl.check_running);
            assert_eq!(
                shared
                    .available_update
                    .as_ref()
                    .map(|u| (u.version.as_str(), u.install)),
                Some(("1.2.0", state))
            );
        }

        shared.available_update = Some(UpdateNotice {
            version: "1.2.0".to_owned(),
            notes_url: None,
            install: UpdateInstall::Available,
        });
        ctrl.on_checked(
            now,
            now_unix,
            Ok(Some(offer("2.0.0"))),
            &mut settings,
            &mut shared,
        );
        assert_eq!(
            shared
                .available_update
                .as_ref()
                .map(|u| (u.version.as_str(), u.install)),
            Some(("2.0.0", UpdateInstall::Available))
        );
    }

    #[test]
    fn check_now_handles_each_outcome_and_missing_updater() {
        let now = Instant::now();
        let now_unix = 1_750_000_000i64;
        let mut ctrl = controller_with_updater();
        let mut settings = AppSettings {
            prefs: zstore::UserPreferences {
                update_mode: UpdateMode::Manual,
                ..zstore::UserPreferences::default()
            },
            ..AppSettings::default()
        };
        let mut shared = SharedWindowState::default();

        let (changed, jobs) = ctrl.handle_intent(UpdateIntent::CheckNow, true, false, &mut shared);
        assert!(changed);
        assert!(matches!(jobs.as_slice(), [UpdateJob::Check { .. }]));
        assert_eq!(shared.update_check, UpdateCheck::Checking);
        ctrl.on_checked(now, now_unix, Ok(None), &mut settings, &mut shared);
        assert_eq!(shared.update_check, UpdateCheck::UpToDate);

        ctrl.handle_intent(UpdateIntent::CheckNow, true, false, &mut shared);
        ctrl.on_checked(
            now,
            now_unix,
            Err("offline".to_owned()),
            &mut settings,
            &mut shared,
        );
        assert_eq!(shared.update_check, UpdateCheck::Failed);

        ctrl.handle_intent(UpdateIntent::CheckNow, true, false, &mut shared);
        ctrl.on_checked(
            now,
            now_unix,
            Ok(Some(offer("9.9.9"))),
            &mut settings,
            &mut shared,
        );
        assert_eq!(shared.update_check, UpdateCheck::Idle);
        assert_eq!(
            shared.available_update.as_ref().map(|u| u.install),
            Some(UpdateInstall::Available)
        );

        ctrl.updater = None;
        ctrl.handle_intent(UpdateIntent::CheckNow, true, false, &mut shared);
        assert_eq!(shared.update_check, UpdateCheck::Unavailable);
    }

    #[test]
    fn cancelled_download_ignores_late_events_and_restart_waits_for_idle() {
        let now = Instant::now();
        let now_unix = 1_750_000_000i64;
        let mut ctrl = controller_with_updater();
        let mut settings = AppSettings::default();
        let mut shared = SharedWindowState::default();

        ctrl.on_checked(
            now,
            now_unix,
            Ok(Some(offer("9.9.9"))),
            &mut settings,
            &mut shared,
        );
        let (changed, jobs) = ctrl.handle_intent(UpdateIntent::Install, true, false, &mut shared);
        assert!(changed);
        let Some(UpdateJob::Stage {
            attempt: attempt1,
            cancel: cancel1,
            ..
        }) = jobs.into_iter().next()
        else {
            panic!("expected Stage job");
        };
        assert!(!cancel1.is_cancelled());
        let preparing = UpdateProgress {
            step: UpdateStep::Preparing,
            percent: None,
        };
        assert!(ctrl.on_progress(attempt1, preparing, &mut shared));
        assert_eq!(
            shared.available_update.as_ref().map(|u| u.install),
            Some(UpdateInstall::Downloading(preparing))
        );

        // Cancel stops attempt 1 and resets install state to Available.
        let (changed, jobs) =
            ctrl.handle_intent(UpdateIntent::CancelDownload, true, false, &mut shared);
        assert!(changed && jobs.is_empty());
        assert!(cancel1.is_cancelled());
        assert_eq!(
            shared.available_update.as_ref().map(|u| u.install),
            Some(UpdateInstall::Available)
        );

        // Start attempt 2; late events from attempt 1 are ignored.
        let (_, jobs) = ctrl.handle_intent(UpdateIntent::Install, true, false, &mut shared);
        let Some(UpdateJob::Stage {
            attempt: attempt2, ..
        }) = jobs.into_iter().next()
        else {
            panic!("expected second Stage job");
        };
        assert!(!ctrl.on_progress(attempt1, UpdateProgress::default(), &mut shared));
        assert!(!ctrl.on_staged(attempt1, Ok(offered("1.0.0")), &mut shared));
        assert!(!ctrl.restart_when_idle);

        // Attempt 2 completes, but unfinished work delays the restart until idle.
        assert!(ctrl.on_staged(attempt2, Ok(offered("9.9.9")), &mut shared));
        assert_eq!(
            shared.available_update.as_ref().map(|u| u.install),
            Some(UpdateInstall::Ready)
        );
        let (changed, jobs) = ctrl.poll_lifecycle(
            now,
            now_unix,
            &settings,
            true,
            false,
            false,
            false,
            &mut shared,
        );
        assert!(!changed && jobs.is_empty());
        assert_eq!(
            shared.available_update.as_ref().map(|u| u.install),
            Some(UpdateInstall::Ready)
        );

        // Once idle, poll_lifecycle emits UpdateJob::Apply and sets Restarting.
        let (changed, jobs) = ctrl.poll_lifecycle(
            now,
            now_unix,
            &settings,
            true,
            false,
            false,
            true,
            &mut shared,
        );
        assert!(changed);
        assert!(matches!(jobs.as_slice(), [UpdateJob::Apply { .. }]));
        assert_eq!(
            shared.available_update.as_ref().map(|u| u.install),
            Some(UpdateInstall::Restarting)
        );
        ctrl.on_applied(Ok(()), &mut shared);
        assert!(ctrl.take_quit_request());
        assert!(!ctrl.take_quit_request(), "true once");
    }
}
