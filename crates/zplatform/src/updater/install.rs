//! Installing a release over the running copy with `rune-update`'s Linux and macOS installers.
//!
//! [`Installer::stage`] downloads a release that [`RuneUpdater::check_verified`] accepted,
//! unpacks it beside the installed copy, and runs its `--version`. [`StagedInstall::apply`]
//! starts a helper process that swaps the two copies once this process exits.
//!
//! `rune-update` reports problems as text that can hold paths and URLs. None of it is passed on:
//! errors here are fixed sentences, [`QuietHooks`] drops the installer's log lines, and
//! [`QuietTransport`] keeps URLs out of what the installer prints to stderr itself.
//!
//! [`RuneUpdater::check_verified`]: super::RuneUpdater::check_verified

use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use rune_update::SigningKeySet;
use rune_update::config::UpdaterConfig;
use rune_update::engine::UpdateEngine;
use rune_update::feed::Feed;
use rune_update::machine::Target;
use rune_update::model::{BuildChannel, UpdateError};
use rune_update::platform::{LastApplyFailure, Platform, StageStep as RuneStep};
use rune_update::store::{ApplyFailureKind, FileUpdateStore, StoreData, UpdateStore};
use rune_update::transport::{HttpRequest, HttpResponse, Transport, TransportError};
use rune_update::trust::{SequenceState, SignatureMode, TrustPolicy};

use self::os::last_apply_failure;
use super::{StageCancel, StageProgress, StageStep, UpdateConfig, read_sequence};
use crate::PlatformError;

/// The display name. `rune-update` derives the package name `piluz` from it, which names the
/// binary in `bin/` and starts the `--version` line it expects.
const DISPLAY_NAME: &str = "Piluz";

/// Stands in for the running executable, so tests can update a scratch install.
///
/// Debug builds never replace themselves without one. Release builds ignore it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallOverride {
    /// The installed executable to update, such as `<root>/bin/piluz`.
    pub exe: PathBuf,
    /// The binary that runs `--apply-update`. `None` uses the running process's own binary, as
    /// release builds do. macOS always uses the staged app.
    pub helper_exe: Option<PathBuf>,
}

/// The trust rules for every check: a signature is required, and `sequence` never goes down.
pub(super) fn trust_policy() -> TrustPolicy {
    TrustPolicy {
        signature_mode: SignatureMode::Required,
        enforce_monotonic_sequence: true,
        ..TrustPolicy::default()
    }
}

/// `rune-update` settings shared by the updater and the `--apply-update` helper.
fn rune_config(version: &str, channel: &str) -> UpdaterConfig {
    let mut config = UpdaterConfig::new(DISPLAY_NAME, version)
        .with_channels(BuildChannel::parse(channel), channel)
        .with_trust(trust_policy());
    config.bundle_id = crate::APP_IDENTITY_ID.to_owned();
    // On macOS this would run the staged app with `--stage-warm`, which Piluz does not handle
    // and would answer by opening a window.
    config.prewarm = false;
    config
}

#[cfg(target_os = "linux")]
fn linux_config(config: &UpdaterConfig) -> rune_update::linux::LinuxUpdateConfig {
    rune_update::linux::LinuxUpdateConfig::from_updater(config)
        .with_wm_class(crate::APP_IDENTITY_ID)
        .with_url_scheme(crate::PILUZ_URL_SCHEME)
}

/// Runs the update helper and exits when the process was started with `--apply-update`, which
/// the previous version does to replace itself. Returns when it was not.
///
/// On Linux it also handles `--install-linux [--prefix <dir>] [--no-xdg]` and
/// `--uninstall-linux [--prefix <dir>]`, which create and remove an install that can update
/// itself. Call it before opening a window, taking the single-instance lock, or touching the
/// data directory.
pub fn run_apply_helper_if_asked(version: &'static str, channel: &'static str) {
    // The helper only reads the data directory to load files into the page cache early.
    let host = rune_update::apply::ApplyHostConfig::new(|| None);
    #[cfg(target_os = "linux")]
    let host = host.with_linux(move || linux_config(&rune_config(version, channel)));
    #[cfg(target_os = "macos")]
    let host = host.with_macos(rune_update::macos::SupervisorOptions::default);
    #[cfg(not(target_os = "linux"))]
    let _ = (version, channel);
    rune_update::apply::run_if_asked_with(host);
}

/// Discards the installer's log lines, which hold paths, and records that there was one.
#[cfg(any(target_os = "linux", target_os = "macos"))]
struct QuietHooks;

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl rune_update::hooks::UpdateHooks for QuietHooks {
    fn on_log(&self, is_error: bool, _msg: &str) {
        if is_error {
            tracing::warn!("the update installer reported an error");
        }
    }
}

/// The injected transport with fixed error text. The installer prints a failed request's error
/// to stderr, where the log redaction does not reach.
///
/// It also fails every request and read after a cancel. The engine's own
/// `cancel_in_flight` ends only what is under way: a delta download it stops can be followed by
/// one of the full archive.
struct QuietTransport {
    inner: Arc<dyn Transport>,
    cancel: StageCancel,
}

impl Transport for QuietTransport {
    fn get(&self, req: &HttpRequest) -> Result<HttpResponse, TransportError> {
        if self.cancel.is_cancelled() {
            return Err(TransportError::Network("cancelled".to_owned()));
        }
        let response = self.inner.get(req).map_err(|err| {
            let text = "the request failed".to_owned();
            match err {
                TransportError::Policy(_) => TransportError::Policy(text),
                TransportError::RedirectRefused(_) => TransportError::RedirectRefused(text),
                TransportError::Tls(_) => TransportError::Tls(text),
                TransportError::Network(_) => TransportError::Network(text),
                TransportError::Io(_) => TransportError::Io(text),
            }
        })?;
        Ok(HttpResponse {
            body: Box::new(QuietBody {
                inner: response.body,
                cancel: self.cancel.clone(),
            }),
            ..response
        })
    }
}

struct QuietBody<R> {
    inner: R,
    cancel: StageCancel,
}

impl<R: Read> Read for QuietBody<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cancel.is_cancelled() {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        self.inner.read(buf).map_err(|err| err.kind().into())
    }
}

/// `rune-update`'s store, with the release `sequence` taken from the file
/// [`RuneUpdater`](super::RuneUpdater) keeps, so both check against one number.
///
/// `rune-update` records a sequence as soon as a manifest passes. Here it is only held in
/// `accepted`; the updater writes it to the file once the release is staged.
struct SequenceStore {
    inner: FileUpdateStore,
    state_path: PathBuf,
    channel: String,
    accepted: Mutex<Option<SequenceState>>,
}

impl SequenceStore {
    fn accepted(&self) -> Option<SequenceState> {
        self.accepted.lock().ok().and_then(|a| a.clone())
    }
}

impl UpdateStore for SequenceStore {
    fn load(&self) -> Result<StoreData, UpdateError> {
        let stored = read_sequence(&self.state_path)
            .map_err(|_| UpdateError::io("update state is unreadable"))?;
        if let Ok(mut accepted) = self.accepted.lock()
            && accepted.is_none()
        {
            accepted.clone_from(&stored);
        }
        let mut data = self.inner.load()?;
        data.last_sequence = None;
        data.sequences_by_channel = stored
            .map(|state| (self.channel.clone(), state))
            .into_iter()
            .collect();
        // `check_verified` already offered this release to the user with bucket 0.
        data.rollout_bucket = Some(0);
        Ok(data)
    }

    fn save(&self, data: &StoreData) -> Result<(), UpdateError> {
        if let Some(state) = data.sequences_by_channel.get(&self.channel) {
            *self
                .accepted
                .lock()
                .map_err(|_| UpdateError::io("update state lock poisoned"))? = Some(state.clone());
        }
        let mut data = data.clone();
        data.last_sequence = None;
        data.sequences_by_channel.clear();
        self.inner.save(&data)
    }
}

/// What the installer needs from [`RuneUpdater`](super::RuneUpdater).
pub(super) struct Installer<'a> {
    pub config: &'a UpdateConfig,
    pub keys: &'a SigningKeySet,
    pub transport: &'a Arc<dyn Transport>,
}

impl Installer<'_> {
    /// The executable to replace, or `None` when this build must not replace itself.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn target_exe(&self) -> Option<PathBuf> {
        if cfg!(debug_assertions) {
            let over = self.config.install_override.as_ref()?;
            Some(over.exe.clone())
        } else {
            std::env::current_exe().ok()
        }
    }

    /// Whether the release file for `target_key` can update this kind of install.
    pub fn accepts_target(&self, target_key: &str) -> bool {
        let preferred = self.preferred_targets();
        preferred.is_empty() || preferred.contains(&target_key)
    }

    /// Whether `version` with this SHA-256 was installed before, did not start, and was rolled
    /// back. A record without a checksum blocks every build of that version.
    ///
    /// Reads the record that [`Platform::peek_last_apply_failure`] reads. Building a
    /// [`Platform`] for it would also clean up staged releases, which a check must not do.
    pub fn is_version_blocked(&self, version: &str, sha256_hex: &str) -> bool {
        self.updates_dir()
            .and_then(|updates| last_apply_failure(&updates))
            .is_some_and(|failure| crashed_as(&failure, version, sha256_hex))
    }

    /// Where releases are staged: next to the update state, in Piluz's data directory.
    fn updates_dir(&self) -> Option<PathBuf> {
        Some(self.config.state_path.parent()?.join("updates"))
    }

    fn rune_config(&self) -> Option<UpdaterConfig> {
        let channel = &self.config.channel;
        let parsed = BuildChannel::parse(channel);
        // `--version` names the channel, and `rune-update` knows only these names. It never
        // updates `local` builds.
        if parsed.as_str() != channel || parsed == BuildChannel::Local {
            return None;
        }
        Some(
            rune_config(&self.config.current_version, channel)
                .with_updates_dir(self.updates_dir()?),
        )
    }
}

#[cfg(target_os = "linux")]
mod os {
    pub(super) use rune_update::linux::receipt::peek_apply_failure_info as last_apply_failure;
    use rune_update::linux::{InstallKind, Linux, LinuxUpdateConfig, detect_install};
    use rune_update::model::TargetArch;

    use super::*;

    impl Installer<'_> {
        fn linux_config(&self) -> Option<LinuxUpdateConfig> {
            // An update replaces the whole install directory, so refuse one that holds, or sits
            // inside, the user's data.
            let data_dir = self.config.state_path.parent()?.to_str()?;
            Some(linux_config(&self.rune_config()?).with_forbidden_data_dir(data_dir))
        }

        fn kind(&self) -> Option<InstallKind> {
            let exe = self.target_exe()?;
            let kind = detect_install(&exe, &self.linux_config()?)?;
            // `detect_install` takes `$APPIMAGE` for this app's own file. Programs started from
            // another AppImage, such as a terminal, inherit its variables, and an update would
            // then replace that app. Only an AppImage's own programs run from its `$APPDIR`.
            if let InstallKind::AppImageInPlace { .. } = kind {
                let mounted = std::env::var_os("APPDIR").map(PathBuf::from)?;
                // Every program runs from below `/`, so that says nothing.
                if !mounted.is_absolute()
                    || mounted.parent().is_none()
                    || !exe.starts_with(&mounted)
                {
                    return None;
                }
            }
            Some(kind)
        }

        pub fn is_replaceable(&self) -> bool {
            matches!(
                self.kind(),
                Some(InstallKind::UnpackedInPlace { .. } | InstallKind::AppImageInPlace { .. })
            )
        }

        /// An AppImage updates from another file than an unpacked install does, with its own
        /// checksum. Checking the same one keeps a single digest for each `sequence`.
        pub fn preferred_targets(&self) -> &'static [&'static str] {
            match (self.kind(), TargetArch::current()) {
                (Some(InstallKind::AppImageInPlace { .. }), Some(TargetArch::X86_64)) => {
                    &["linux-x64-appimage", "linux-x86_64-appimage"]
                }
                (Some(InstallKind::AppImageInPlace { .. }), Some(TargetArch::Aarch64)) => {
                    &["linux-arm64-appimage", "linux-aarch64-appimage"]
                }
                _ => &[],
            }
        }

        pub(super) fn platform(&self, engine: Arc<UpdateEngine>) -> Option<Box<dyn Platform>> {
            if !self.is_replaceable() {
                return None;
            }
            let exe = self.target_exe()?;
            let platform =
                Linux::with_engine(&exe, self.linux_config()?, engine, Arc::new(QuietHooks))?;
            let helper = self
                .config
                .install_override
                .as_ref()
                .filter(|_| cfg!(debug_assertions))
                .and_then(|over| over.helper_exe.clone());
            Some(match helper {
                Some(helper) => Box::new(platform.with_helper_exe(helper)),
                None => Box::new(platform),
            })
        }
    }
}

#[cfg(target_os = "macos")]
mod os {
    use rune_update::macos::bundle::check_replaceable;
    pub(super) use rune_update::macos::receipt::peek_apply_failure_info as last_apply_failure;
    use rune_update::macos::{
        MacPlatform, MacUpdateConfig, bundle_info, bundle_root_from_exe, updates_disabled_by_policy,
    };

    use super::*;

    impl Installer<'_> {
        pub fn is_replaceable(&self) -> bool {
            let app = self
                .rune_config()
                .and_then(|_| self.target_exe()?.canonicalize().ok())
                .and_then(|exe| bundle_root_from_exe(&exe));
            let Some(app) = app else {
                return false;
            };
            bundle_info(&app).is_ok_and(|info| info.id == crate::APP_IDENTITY_ID)
                && !updates_disabled_by_policy(crate::APP_IDENTITY_ID)
                && check_replaceable(&app, DISPLAY_NAME).is_ok()
        }

        pub fn preferred_targets(&self) -> &'static [&'static str] {
            &[]
        }

        pub(super) fn platform(&self, engine: Arc<UpdateEngine>) -> Option<Box<dyn Platform>> {
            if !self.is_replaceable() {
                return None;
            }
            let platform = MacPlatform::with_engine(
                &self.target_exe()?,
                self.rune_config()?,
                MacUpdateConfig::default(),
                engine,
                Arc::new(QuietHooks),
            )?;
            Some(Box::new(platform))
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod os {
    use super::*;

    /// Nothing is ever installed here, so nothing was rolled back.
    pub(super) fn last_apply_failure(_updates: &std::path::Path) -> Option<LastApplyFailure> {
        None
    }

    impl Installer<'_> {
        /// The Windows package is a portable ZIP, which has no installer to update it.
        pub fn is_replaceable(&self) -> bool {
            false
        }

        pub fn preferred_targets(&self) -> &'static [&'static str] {
            &[]
        }

        pub(super) fn platform(&self, _engine: Arc<UpdateEngine>) -> Option<Box<dyn Platform>> {
            None
        }
    }
}

/// Whether `failure` is a rollback of `version` after it did not start.
fn crashed_as(failure: &LastApplyFailure, version: &str, sha256_hex: &str) -> bool {
    failure.kind == ApplyFailureKind::ReplacementCrashed
        && failure.version == version
        && failure
            .digest
            .as_deref()
            .is_none_or(|d| d.eq_ignore_ascii_case(sha256_hex))
}

fn refused(reason: &str) -> PlatformError {
    PlatformError::Backend(format!("update not installed: {reason}"))
}

/// A report of the installer. A `total` of 0 says that it does not know.
fn progress(step: RuneStep, done: u64, total: u64) -> StageProgress {
    StageProgress {
        step: match step {
            RuneStep::Downloading { .. } => StageStep::Downloading,
            RuneStep::Patching | RuneStep::Unpacking => StageStep::Unpacking,
            RuneStep::Verifying => StageStep::Verifying,
        },
        done,
        total: (total > 0).then_some(total),
    }
}

/// Why staging stopped, from the last step it reported.
fn stage_error(step: Option<StageStep>) -> PlatformError {
    refused(match step {
        None => "the download could not start",
        Some(StageStep::Downloading) => "the download failed or did not match its signed checksum",
        Some(StageStep::Unpacking) => {
            "the archive did not match its signed checksum or could not be unpacked"
        }
        Some(StageStep::Verifying) => "the new version did not pass its --version check",
    })
}

/// A release unpacked and checked next to the installed copy.
pub(super) struct StagedInstall {
    platform: Box<dyn Platform>,
    version: String,
    sha256_hex: String,
}

impl Installer<'_> {
    /// Downloads and unpacks the release that `expected` and `version` identify, both taken from
    /// a manifest entry that passed [`check_verified`](super::RuneUpdater::check_verified).
    ///
    /// The installer reads the manifest again and verifies it again, so this refuses to go on
    /// unless it arrived at the same release.
    pub fn stage(
        &self,
        feed: Arc<dyn Feed>,
        version: &str,
        expected: &SequenceState,
        cancel: &StageCancel,
        report: &dyn Fn(StageProgress),
    ) -> Result<StagedInstall, PlatformError> {
        let unavailable = PlatformError::Unavailable("this copy of Piluz cannot update itself");
        let (Some(rune_config), Some(updates)) = (self.rune_config(), self.updates_dir()) else {
            return Err(unavailable);
        };
        // Before `with_engine`, which cleans up in the updates directory.
        if !self.is_replaceable() {
            return Err(unavailable);
        }
        crate::fsutil::create_private_dir(&updates)
            .map_err(|e| super::io_error("creating the staging directory", &e))?;
        let store = Arc::new(SequenceStore {
            inner: FileUpdateStore::new(updates.join("updater-store.json")),
            state_path: self.config.state_path.clone(),
            channel: self.config.channel.clone(),
            accepted: Mutex::new(None),
        });
        let transport = Arc::new(QuietTransport {
            inner: self.transport.clone(),
            cancel: cancel.clone(),
        });
        let engine = Arc::new(
            UpdateEngine::new(rune_config, feed, transport, store.clone())
                .with_signing_keys(self.keys.clone()),
        );
        // Weak, because the engine holds the transport, which holds `cancel`.
        let running = Arc::downgrade(&engine);
        cancel.on_cancel(move || {
            if let Some(running) = running.upgrade() {
                running.cancel_in_flight();
            }
        });
        let Some(platform) = self.platform(engine) else {
            return Err(unavailable);
        };

        let checked = platform.check();
        cancel.check()?;
        match checked {
            Ok(Some(Target::Restart(offered))) if offered == version => {}
            Ok(Some(Target::Restart(_))) | Ok(None) => {
                return Err(refused("the offered release changed during the check"));
            }
            Ok(Some(Target::Installed(_))) => {
                return Err(refused(
                    "a newer version is installed, restart Piluz to use it",
                ));
            }
            Ok(Some(Target::External { .. })) => {
                return Err(refused("the release has no file for this kind of install"));
            }
            Err(_) => return Err(refused("the release did not pass its second check")),
        }
        if store.accepted().as_ref() != Some(expected) {
            return Err(refused("the offered release changed during the check"));
        }
        let digest = expected.last_digest.trim_start_matches("sha256:");
        if self.is_version_blocked(version, digest) {
            return Err(PlatformError::UpdateRolledBack);
        }

        let step = std::cell::Cell::new(None);
        let staged = platform.stage(&|now, done, total| {
            let progress = progress(now, done, total);
            step.set(Some(progress.step));
            report(progress);
        });
        // A release staged just before the cancel stays unused, and the next staging clears it.
        cancel.check()?;
        staged.map_err(|_| stage_error(step.get()))?;
        if !platform
            .staged_digest()
            .is_some_and(|d| d.eq_ignore_ascii_case(digest))
        {
            return Err(refused("the staged files are not the offered release"));
        }
        Ok(StagedInstall {
            platform,
            version: version.to_owned(),
            sha256_hex: digest.to_owned(),
        })
    }
}

impl StagedInstall {
    /// Starts the helper that swaps the staged release in and launches it after this process
    /// exits. On Linux this returns once the new version has started and waits for that exit.
    pub fn apply(&self) -> Result<(), PlatformError> {
        self.platform
            .install()
            .map_err(|_| refused("the update helper could not replace the installed version"))
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn sha256_hex(&self) -> &str {
        &self.sha256_hex
    }

    /// Whether [`Self::apply`] can be tried again. A staged release that failed a check is
    /// deleted.
    pub fn is_ready(&self) -> bool {
        self.platform.has_staged()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crashed_as_handles_missing_digest_case_insensitive_hex_and_other_kinds() {
        let crash_no_digest = LastApplyFailure {
            kind: ApplyFailureKind::ReplacementCrashed,
            version: "1.2.0".to_owned(),
            digest: None,
            message: String::new(),
        };
        assert!(crashed_as(&crash_no_digest, "1.2.0", "deadbeef"));
        assert!(!crashed_as(&crash_no_digest, "1.2.1", "deadbeef"));

        let crash_digest = LastApplyFailure {
            kind: ApplyFailureKind::ReplacementCrashed,
            version: "1.2.0".to_owned(),
            digest: Some("AABB".to_owned()),
            message: String::new(),
        };
        assert!(crashed_as(&crash_digest, "1.2.0", "aabb"));
        assert!(!crashed_as(&crash_digest, "1.2.0", "ccdd"));

        let other = LastApplyFailure {
            kind: ApplyFailureKind::VerificationFailed,
            version: "1.2.0".to_owned(),
            digest: None,
            message: String::new(),
        };
        assert!(!crashed_as(&other, "1.2.0", "aabb"));
    }
}
