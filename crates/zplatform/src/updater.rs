//! Application updates through `rune-update`.
//!
//! [`RuneUpdater`] fetches a signed `schema: 1` manifest with Rune's [`StaticJsonFeed`], checks
//! its Ed25519 signature against the configured public keys, refuses a release `sequence` lower
//! than the last one this installation accepted, and downloads the payload through
//! [`VerifiedBodyReader`] so a short, long, or altered payload never reaches its final path.
//! [`Updater::stage_update`] and [`Updater::apply_staged_update`] install a release over the
//! running copy, where [`Updater::can_self_update`] says that is possible.
//!
//! HTTP goes through an injected [`Transport`], so `zplatform` itself carries no HTTP or TLS
//! stack. The types needed to write one are re-exported here.
//!
//! Nothing in this module logs or formats `state_path`, and URLs only appear with their
//! userinfo, query, and fragment replaced by `[REDACTED]`.

mod install;
mod stage;

use std::cmp::Ordering as CmpOrdering;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use rune_update::feed::{CheckCtx, Feed, FeedOutcome, StaticJsonFeed, VersionPolicy};
use rune_update::model::{
    BuildChannel, Checksum, InstallKind, LinuxPkgKind, TargetArch, TargetOs, TargetPlatform,
    UpdateError, UpdateErrorKind,
};
use rune_update::transport::VerifiedBodyReader;
use rune_update::trust::{SequenceState, TargetSigningMeta, check_monotonic_sequence};
use rune_update::{Ed25519Verifier, SigningKeySet};
use serde::{Deserialize, Serialize};

use self::install::{Installer, StagedInstall};
use crate::fsutil::{
    MAX_PRIVATE_FILE_BYTES, TempFileGuard, create_private_temp, read_private_bounded,
    write_private_atomic,
};
use crate::logging::{REDACTED, redact_str};
use crate::{PlatformError, UpdateInfo, Updater};

pub use self::install::{InstallOverride, run_apply_helper_if_asked};
pub use self::stage::{StageCancel, StageProgress, StageStep};
pub use rune_update::transport::{HttpRequest, HttpResponse, Transport, TransportError};

/// Longest channel name [`RuneUpdater::new`] accepts.
const MAX_CHANNEL_LEN: usize = 64;
/// Longest version or target key kept in a downloaded file name.
const MAX_NAME_COMPONENT_LEN: usize = 64;

/// Settings for [`RuneUpdater`].
#[derive(Clone, PartialEq, Eq)]
pub struct UpdateConfig {
    /// The signed `schema: 1` manifest. Must be `https://` without credentials, or loopback
    /// `http://` in a debug build when `allow_loopback_http` is set.
    pub manifest_url: String,
    /// The running build's SemVer version, such as `env!("CARGO_PKG_VERSION")`.
    pub current_version: String,
    /// Release channel the manifest must name, such as `stable`.
    pub channel: String,
    /// App name the manifest must name.
    pub app_name: String,
    /// Artifact name the manifest must name.
    pub artifact_name: String,
    /// Trusted Ed25519 public keys, each 32 bytes as standard base64 or 64 hex digits. A
    /// release signed by any one of them is accepted.
    pub public_keys: Vec<String>,
    /// File recording the highest release `sequence` this installation has downloaded. Releases
    /// are staged in the `updates` directory next to it.
    pub state_path: PathBuf,
    /// Accepts `http://127.0.0.1`, `http://localhost`, and `http://[::1]` manifest and asset
    /// URLs, for local test servers. Release builds (without `debug_assertions`) refuse them
    /// even when this is set, as `rune-update` does.
    pub allow_loopback_http: bool,
    /// The install to update in a debug build, which otherwise never replaces itself. Release
    /// builds update the running executable whatever this says.
    pub install_override: Option<InstallOverride>,
}

impl fmt::Debug for UpdateConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UpdateConfig")
            .field("manifest_url", &redact_url(&self.manifest_url))
            .field("current_version", &self.current_version)
            .field("channel", &self.channel)
            .field("app_name", &self.app_name)
            .field("artifact_name", &self.artifact_name)
            .field("public_keys", &self.public_keys.len())
            .field("allow_loopback_http", &self.allow_loopback_http)
            .finish_non_exhaustive()
    }
}

/// A release whose manifest entry passed signature, identity, version, URL, and `sequence`
/// checks. The payload itself is verified by [`RuneUpdater::download_and_verify`].
#[derive(Clone, PartialEq, Eq)]
pub struct VerifiedUpdate {
    pub info: UpdateInfo,
    /// The manifest's release `sequence`, recorded once the payload is downloaded.
    pub sequence: u64,
    pub asset_url: String,
    /// Expected SHA-256 of the payload, lowercase hex.
    pub sha256_hex: String,
    /// Expected payload length in bytes.
    pub size_bytes: u64,
    /// Manifest target the payload was taken from, such as `linux-x86_64`.
    pub target_key: String,
}

impl fmt::Debug for VerifiedUpdate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VerifiedUpdate")
            .field("info", &self.info)
            .field("sequence", &self.sequence)
            .field("asset_url", &redact_url(&self.asset_url))
            .field("sha256_hex", &self.sha256_hex)
            .field("size_bytes", &self.size_bytes)
            .field("target_key", &self.target_key)
            .finish()
    }
}

/// [`Updater`] over `rune-update`'s static JSON feed and Ed25519 trust checks.
///
/// Calls block on the network and the file system, so callers must run them off the UI thread.
pub struct RuneUpdater {
    config: UpdateConfig,
    keys: SigningKeySet,
    transport: Arc<dyn Transport>,
    platform: TargetPlatform,
    /// Serializes the final sequence check, file promotion, and state write of concurrent
    /// downloads on this updater.
    state_lock: Mutex<()>,
    /// The release waiting for [`Updater::apply_staged_update`]. Held for the whole of a staging
    /// or an apply, so two never run at once.
    staged: Mutex<Option<StagedInstall>>,
    /// The last check found a release without a file for this kind of install.
    no_file_for_install: AtomicBool,
}

impl fmt::Debug for RuneUpdater {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RuneUpdater")
            .field("config", &self.config)
            .field("target_key", &self.platform.target_key())
            .finish_non_exhaustive()
    }
}

impl RuneUpdater {
    /// Validates `config` and builds an updater that fetches through `transport`.
    ///
    /// Fails when the manifest URL is not `https://` (or allowed loopback `http://`) or carries
    /// credentials, when `public_keys` is empty or any key is not a 32-byte base64 or hex
    /// value, when `current_version` is not SemVer, when `channel`, `app_name`, or
    /// `artifact_name` is empty or unsafe, or when this OS and CPU have no update target.
    pub fn new(config: UpdateConfig, transport: Arc<dyn Transport>) -> Result<Self, PlatformError> {
        validate_update_url(
            &config.manifest_url,
            config.allow_loopback_http,
            "update manifest URL",
        )?;
        if !is_semver(&config.current_version) {
            return Err(config_error("current_version is not a SemVer version"));
        }
        if !is_safe_channel(&config.channel) {
            return Err(config_error(
                "channel must be 1-64 ASCII letters, digits, '.', '-', or '_'",
            ));
        }
        for (label, value) in [
            ("app_name", &config.app_name),
            ("artifact_name", &config.artifact_name),
        ] {
            if value.trim().is_empty() || value.chars().any(char::is_control) {
                return Err(PlatformError::Backend(format!(
                    "invalid update config: {label} must be non-empty text"
                )));
            }
        }
        if config.public_keys.is_empty() {
            return Err(config_error("no update public keys configured"));
        }
        let mut raw_keys = Vec::with_capacity(config.public_keys.len());
        for (i, key) in config.public_keys.iter().enumerate() {
            let parsed = parse_public_key(key).ok_or_else(|| {
                PlatformError::Backend(format!(
                    "invalid update config: public key {i} is not 32 bytes of base64 or hex"
                ))
            })?;
            raw_keys.push(parsed);
        }
        let platform = current_platform().ok_or(PlatformError::Unavailable(
            "no update target for this OS and CPU",
        ))?;
        Ok(Self {
            config,
            keys: SigningKeySet::from_ed25519_keys(&raw_keys),
            transport,
            platform,
            state_lock: Mutex::new(()),
            staged: Mutex::new(None),
            no_file_for_install: AtomicBool::new(false),
        })
    }

    fn installer(&self) -> Installer<'_> {
        Installer {
            config: &self.config,
            keys: &self.keys,
            transport: &self.transport,
        }
    }

    fn feed(&self) -> StaticJsonFeed {
        StaticJsonFeed::new(self.config.manifest_url.clone())
            .with_expected_identity(
                self.config.app_name.clone(),
                self.config.artifact_name.clone(),
                self.config.channel.clone(),
            )
            .with_version_policy(VersionPolicy::SemverNewer)
            // Flat (non-`schema: 1`) manifests carry no identity or sequence, so refuse them.
            .with_require_rollout_percent(true)
    }

    /// Fetches the manifest and returns the offered release if it is newer than the running
    /// build and passes every manifest check, or `Ok(None)` when there is nothing to install.
    ///
    /// Rejects manifests that are unsigned or signed by an untrusted key, that name another
    /// app, artifact, or channel, whose payload URL is not allowed, or whose `sequence` is lower
    /// than the stored one (or equal to it with a different payload). A release that was rolled
    /// back is still offered, with [`UpdateInfo::blocked_after_rollback`] set.
    pub fn check_verified(&self) -> Result<Option<VerifiedUpdate>, PlatformError> {
        let mut preferred = self.installer().preferred_targets().to_vec();
        preferred.push(self.platform.target_key());
        let ctx = CheckCtx {
            transport: self.transport.as_ref(),
            platform: self.platform,
            current_version: &self.config.current_version,
            installed_sha256: None,
            build_channel: BuildChannel::parse(&self.config.channel),
            feed_channel: &self.config.channel,
            rollout_bucket: 0,
            preferred_targets: &preferred,
            cache: None,
        };
        let candidate = match self
            .feed()
            .check(&ctx)
            .map_err(|e| update_error("update check failed", &e))?
        {
            FeedOutcome::Available(candidate) => *candidate,
            FeedOutcome::UpToDate
            | FeedOutcome::NotModified
            | FeedOutcome::NoTarget
            | FeedOutcome::RolloutDeferred { .. } => return Ok(None),
        };

        let sequence = candidate
            .offer
            .sequence
            .ok_or_else(|| PlatformError::Backend("update manifest has no sequence".into()))?;
        if sequence == 0 {
            return Err(PlatformError::Backend(
                "update manifest rejected: release sequence is zero".into(),
            ));
        }
        let payload = candidate
            .offer
            .payload
            .as_ref()
            .ok_or_else(|| PlatformError::Backend("update manifest has no payload".into()))?;
        let previous = read_sequence(&self.config.state_path)?;
        install::trust_policy()
            .verify_target_with_keys(
                TargetSigningMeta {
                    app: &candidate.app,
                    artifact: &candidate.artifact,
                    channel: &candidate.channel,
                    sequence,
                    version: &candidate.offer.version,
                    target_key: &candidate.target_key,
                    size: payload.size,
                    checksum: payload.checksum,
                },
                None,
                payload.signature.as_deref(),
                previous.as_ref(),
                &self.keys,
                &Ed25519Verifier,
            )
            .map_err(|e| update_error("update manifest rejected", &e))?;

        if !matches!(payload.checksum, Checksum::Sha256(_)) {
            return Err(PlatformError::Backend(
                "update manifest rejected: payload has no SHA-256 checksum".into(),
            ));
        }
        if !is_semver(&candidate.offer.version) {
            return Err(PlatformError::Backend(
                "update manifest rejected: release version is not SemVer".into(),
            ));
        }
        // The feed already applied `SemverNewer`; confirm it so a lenient comparison there can
        // never offer the running version or an older one.
        if rune_update::feed::compare_semver(&candidate.offer.version, &self.config.current_version)
            != Some(CmpOrdering::Greater)
        {
            return Ok(None);
        }
        validate_update_url(
            &payload.url,
            self.config.allow_loopback_http,
            "update asset URL",
        )?;

        // The signature does not cover `notes`, so whoever can edit the manifest can change it.
        // Only the origin that serves the manifest may be linked.
        let notes_url = candidate.offer.notes.filter(|notes| {
            validate_update_url(notes, false, "release notes URL").is_ok()
                && same_origin(notes, &self.config.manifest_url)
        });
        let sha256_hex = payload.checksum.to_hex();
        let blocked_after_rollback = self
            .installer()
            .is_version_blocked(&candidate.offer.version, &sha256_hex);
        Ok(Some(VerifiedUpdate {
            info: UpdateInfo {
                version: candidate.offer.version.clone(),
                notes_url,
                blocked_after_rollback,
            },
            sequence,
            asset_url: payload.url.clone(),
            sha256_hex,
            size_bytes: payload.size,
            target_key: candidate.target_key,
        }))
    }

    /// Downloads `update`'s payload into `dest_dir` and returns the path of the verified file.
    ///
    /// The body streams into an owner-only temporary file through [`VerifiedBodyReader`], which
    /// fails on any length or SHA-256 mismatch; the temporary file is then removed and nothing
    /// is promoted. A verified file is renamed to `piluz-update-<version>-<target_key>` (both
    /// parts reduced to ASCII letters, digits, `.`, `-`, and `_`; the asset URL plays no part)
    /// and the release `sequence` is written to `state_path`.
    pub fn download_and_verify(
        &self,
        update: &VerifiedUpdate,
        dest_dir: &Path,
    ) -> Result<PathBuf, PlatformError> {
        validate_update_url(
            &update.asset_url,
            self.config.allow_loopback_http,
            "update asset URL",
        )?;
        if update.size_bytes == 0 {
            return Err(PlatformError::Backend("update payload size is zero".into()));
        }
        if update.sequence == 0 {
            return Err(PlatformError::Backend(
                "update download refused: release sequence is zero".into(),
            ));
        }
        let checksum = Checksum::from_hex_sha256(&update.sha256_hex).map_err(|_| {
            PlatformError::Backend("update payload checksum is not SHA-256 hex".into())
        })?;
        let digest = checksum.to_tagged_string();
        // Fail fast before fetching; the check is repeated under `state_lock` after download.
        self.next_sequence(update.sequence, &digest)?;

        fs::create_dir_all(dest_dir).map_err(|e| io_error("creating update directory", &e))?;
        let response = self
            .transport
            .get(&HttpRequest {
                url: update.asset_url.clone(),
                headers: Vec::new(),
                timeout: None,
            })
            .map_err(|e| {
                PlatformError::Backend(format!(
                    "update download failed: {}",
                    sanitize_detail(&e.to_string())
                ))
            })?;
        if response.status != 200 {
            return Err(PlatformError::Backend(format!(
                "update download failed with HTTP status {}",
                response.status
            )));
        }

        let (temp, mut file) = create_private_temp(dest_dir, "piluz-update", ".part")
            .map_err(|e| io_error("creating update file", &e))?;
        let guard = TempFileGuard::new(temp.clone());
        let mut reader = VerifiedBodyReader::new(response.body, update.size_bytes, checksum);
        io::copy(&mut reader, &mut file).map_err(|e| payload_error(&e))?;
        reader.finish().map_err(|e| payload_error(&e))?;
        file.sync_all()
            .map_err(|e| io_error("writing update file", &e))?;
        drop(file);

        // Another download may have recorded a newer sequence while this one was in flight.
        // Re-check under the lock; on failure `guard` deletes the temporary file.
        let _state = self
            .state_lock
            .lock()
            .map_err(|_| PlatformError::Poisoned)?;
        let next = self.next_sequence(update.sequence, &digest)?;
        let final_path =
            dest_dir.join(artifact_file_name(&update.info.version, &update.target_key));
        fs::rename(&temp, &final_path).map_err(|e| io_error("promoting update file", &e))?;
        guard.keep();
        if let Err(err) = self.store_sequence(&next) {
            let _ = fs::remove_file(&final_path);
            return Err(err);
        }
        Ok(final_path)
    }

    /// The state to record for `sequence`, or an error when it is below the stored sequence
    /// (or equal to it with a different digest).
    fn next_sequence(&self, sequence: u64, digest: &str) -> Result<SequenceState, PlatformError> {
        let previous = read_sequence(&self.config.state_path)?;
        check_monotonic_sequence(previous.as_ref(), sequence, digest)
            .map_err(|e| update_error("update download refused", &e))
    }

    fn store_sequence(&self, state: &SequenceState) -> Result<(), PlatformError> {
        let record = SequenceRecord {
            last_sequence: state.last_sequence,
            last_digest: state.last_digest.clone(),
        };
        let bytes = serde_json::to_vec(&record)
            .map_err(|_| PlatformError::Backend("encoding update state failed".into()))?;
        write_private_atomic(&self.config.state_path, &bytes)
            .map_err(|e| io_error("writing update state", &e))
    }
}

impl Updater for RuneUpdater {
    fn check_for_updates(&self) -> Result<Option<UpdateInfo>, PlatformError> {
        let update = self.check_verified()?;
        let no_file = update
            .as_ref()
            .is_some_and(|u| !self.installer().accepts_target(&u.target_key));
        self.no_file_for_install.store(no_file, Ordering::Relaxed);
        Ok(update.map(|update| update.info))
    }

    fn can_self_update(&self) -> bool {
        !self.no_file_for_install.load(Ordering::Relaxed) && self.installer().is_replaceable()
    }

    fn stage_update(
        &self,
        cancel: &StageCancel,
        report: &dyn Fn(StageProgress),
    ) -> Result<UpdateInfo, PlatformError> {
        // Waits for a cancelled staging whose last read has not returned.
        let mut staged = self.staged.lock().map_err(|_| PlatformError::Poisoned)?;
        cancel.check()?;
        *staged = None;
        if !self.can_self_update() {
            return Err(PlatformError::Unavailable(
                "this copy of Piluz cannot update itself",
            ));
        }
        let update = self
            .check_verified()?
            .ok_or_else(|| PlatformError::Backend("there is no newer release".into()))?;
        let release = SequenceState {
            last_sequence: update.sequence,
            last_digest: format!("sha256:{}", update.sha256_hex),
        };
        cancel.check()?;
        let install = self.installer().stage(
            Arc::new(self.feed()),
            &update.info.version,
            &release,
            cancel,
            report,
        )?;
        // As in `download_and_verify`, another download may have recorded a newer sequence.
        let _state = self
            .state_lock
            .lock()
            .map_err(|_| PlatformError::Poisoned)?;
        self.store_sequence(&self.next_sequence(release.last_sequence, &release.last_digest)?)?;
        *staged = Some(install);
        Ok(update.info)
    }

    fn has_staged_update(&self) -> bool {
        self.staged.try_lock().is_ok_and(|staged| staged.is_some())
    }

    fn apply_staged_update(&self) -> Result<(), PlatformError> {
        let mut staged = self.staged.lock().map_err(|_| PlatformError::Poisoned)?;
        let Some(install) = staged.as_ref() else {
            return Err(PlatformError::Backend("no update is ready".into()));
        };
        let result = install.apply();
        // The new version may have exited while this one still ran, so say so now and not after
        // another click.
        let crashed = result.is_err()
            && self
                .installer()
                .is_version_blocked(install.version(), install.sha256_hex());
        if result.is_ok() || crashed || !install.is_ready() {
            *staged = None;
        }
        if crashed {
            return Err(PlatformError::UpdateRolledBack);
        }
        result
    }
}

/// The release `sequence` recorded at `path`, or `None` before the first download.
fn read_sequence(path: &Path) -> Result<Option<SequenceState>, PlatformError> {
    let bytes = match read_private_bounded(path, MAX_PRIVATE_FILE_BYTES) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_error("reading update state", &e)),
    };
    let record: SequenceRecord = serde_json::from_slice(&bytes)
        .map_err(|_| PlatformError::Backend("update state file is corrupt".into()))?;
    Ok(Some(SequenceState {
        last_sequence: record.last_sequence,
        last_digest: record.last_digest,
    }))
}

/// Persisted form of [`SequenceState`].
#[derive(Serialize, Deserialize)]
struct SequenceRecord {
    last_sequence: u64,
    last_digest: String,
}

/// In-memory [`Updater`] for headless runs and tests. Clones share state.
#[derive(Clone, Debug, Default)]
pub struct MemoryUpdater {
    offered: Arc<Mutex<Option<UpdateInfo>>>,
    checks: Arc<AtomicU64>,
    can_self_update: Arc<AtomicBool>,
    fail_checks: Arc<AtomicBool>,
    fail_installs: Arc<AtomicBool>,
    fail_applies: Arc<AtomicBool>,
    progress: Arc<Mutex<Vec<StageProgress>>>,
    hold_staging: Arc<AtomicBool>,
    staged: Arc<AtomicBool>,
    applied: Arc<AtomicU64>,
}

impl MemoryUpdater {
    /// An updater that reports no update.
    pub fn new() -> Self {
        Self::default()
    }

    /// An updater that offers `info`.
    pub fn with_update(info: UpdateInfo) -> Self {
        let updater = Self::new();
        if let Ok(mut offered) = updater.offered.lock() {
            *offered = Some(info);
        }
        updater
    }

    /// Replaces the offered update.
    pub fn set_update(&self, info: Option<UpdateInfo>) -> Result<(), PlatformError> {
        *self.offered.lock().map_err(|_| PlatformError::Poisoned)? = info;
        Ok(())
    }

    /// How many times [`Updater::check_for_updates`] has run on this updater or its clones.
    pub fn check_count(&self) -> u64 {
        self.checks.load(Ordering::Relaxed)
    }

    /// Sets what [`Updater::can_self_update`] answers, `false` at first.
    pub fn set_can_self_update(&self, can: bool) {
        self.can_self_update.store(can, Ordering::Relaxed);
    }

    /// Makes checks fail, or work again.
    pub fn set_fail_checks(&self, fail: bool) {
        self.fail_checks.store(fail, Ordering::Relaxed);
    }

    /// Makes applying fail and keep the staged update, or work again.
    pub fn set_fail_applies(&self, fail: bool) {
        self.fail_applies.store(fail, Ordering::Relaxed);
    }

    /// What every staging reports before it ends.
    pub fn set_progress(&self, progress: Vec<StageProgress>) -> Result<(), PlatformError> {
        *self.progress.lock().map_err(|_| PlatformError::Poisoned)? = progress;
        Ok(())
    }

    /// Keeps a staging from ending, after its reports, until it is cancelled or this is unset.
    pub fn set_hold_staging(&self, hold: bool) {
        self.hold_staging.store(hold, Ordering::SeqCst);
    }

    /// Makes staging and applying fail, or work again.
    pub fn set_fail_installs(&self, fail: bool) {
        self.fail_installs.store(fail, Ordering::Relaxed);
    }

    /// How many staged updates were applied.
    pub fn applied_count(&self) -> u64 {
        self.applied.load(Ordering::Relaxed)
    }
}

impl Updater for MemoryUpdater {
    fn check_for_updates(&self) -> Result<Option<UpdateInfo>, PlatformError> {
        self.checks.fetch_add(1, Ordering::Relaxed);
        if self.fail_checks.load(Ordering::Relaxed) {
            return Err(PlatformError::Backend("the check failed".into()));
        }
        Ok(self
            .offered
            .lock()
            .map_err(|_| PlatformError::Poisoned)?
            .clone())
    }

    fn can_self_update(&self) -> bool {
        self.can_self_update.load(Ordering::Relaxed)
    }

    fn stage_update(
        &self,
        cancel: &StageCancel,
        report: &dyn Fn(StageProgress),
    ) -> Result<UpdateInfo, PlatformError> {
        let progress = self.progress.lock().map_err(|_| PlatformError::Poisoned)?;
        for progress in progress.clone() {
            report(progress);
        }
        drop(progress);
        while self.hold_staging.load(Ordering::SeqCst) && !cancel.is_cancelled() {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        cancel.check()?;
        if self.fail_installs.load(Ordering::Relaxed) {
            return Err(PlatformError::Backend("staging failed".into()));
        }
        let offered = self.offered.lock().map_err(|_| PlatformError::Poisoned)?;
        let info = offered
            .clone()
            .filter(|_| self.can_self_update())
            .ok_or(PlatformError::Unavailable("nothing to stage"))?;
        if info.blocked_after_rollback {
            return Err(PlatformError::UpdateRolledBack);
        }
        self.staged.store(true, Ordering::Relaxed);
        Ok(info)
    }

    fn has_staged_update(&self) -> bool {
        self.staged.load(Ordering::Relaxed)
    }

    fn apply_staged_update(&self) -> Result<(), PlatformError> {
        if self.fail_applies.load(Ordering::Relaxed) {
            return Err(PlatformError::Backend("applying failed".into()));
        }
        if self.fail_installs.load(Ordering::Relaxed) || !self.staged.swap(false, Ordering::Relaxed)
        {
            return Err(PlatformError::Backend("applying failed".into()));
        }
        self.applied.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}

fn config_error(reason: &str) -> PlatformError {
    PlatformError::Backend(format!("invalid update config: {reason}"))
}

/// The update target for this build, or `None` on an OS or CPU `rune-update` has no key for.
fn current_platform() -> Option<TargetPlatform> {
    let os = TargetOs::current()?;
    let arch = TargetArch::current()?;
    let install = match os {
        TargetOs::Linux => InstallKind::Linux(LinuxPkgKind::Unknown),
        TargetOs::Macos => InstallKind::MacosApp,
        TargetOs::Windows => InstallKind::WindowsBundle,
    };
    Some(TargetPlatform { os, arch, install })
}

/// True when both URLs parse and have the same scheme, host, and port (explicit or default).
fn same_origin(a: &str, b: &str) -> bool {
    let (Ok(a), Ok(b)) = (url::Url::parse(a), url::Url::parse(b)) else {
        return false;
    };
    a.scheme() == b.scheme()
        && a.host().is_some()
        && a.host() == b.host()
        && a.port_or_known_default() == b.port_or_known_default()
}

/// Checks that `raw` is an `https://` URL with a host and no userinfo, or, in debug builds, a
/// loopback `http://` URL when `allow_loopback_http` is set. The error names `label`, never the
/// URL.
fn validate_update_url(
    raw: &str,
    allow_loopback_http: bool,
    label: &str,
) -> Result<(), PlatformError> {
    validate_update_url_in_build(raw, allow_loopback_http, cfg!(debug_assertions), label)
}

/// [`validate_update_url`] with the build type as a parameter, so tests can check release
/// behavior from a debug build.
fn validate_update_url_in_build(
    raw: &str,
    allow_loopback_http: bool,
    debug_build: bool,
    label: &str,
) -> Result<(), PlatformError> {
    let allow_loopback_http = allow_loopback_http && debug_build;
    let refuse = || {
        PlatformError::Backend(format!(
            "{label} must be https:// without credentials{}",
            if allow_loopback_http {
                ", or loopback http://"
            } else {
                ""
            }
        ))
    };
    if raw.is_empty()
        || raw
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return Err(refuse());
    }
    let rest = if let Some(rest) = raw.strip_prefix("https://") {
        rest
    } else if let Some(rest) = raw.strip_prefix("http://") {
        if !(allow_loopback_http && rune_update::feed::is_loopback_http(raw)) {
            return Err(refuse());
        }
        rest
    } else {
        return Err(refuse());
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') {
        return Err(refuse());
    }
    let parsed = url::Url::parse(raw).map_err(|_| refuse())?;
    if parsed.host_str().is_none_or(str::is_empty)
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(refuse());
    }
    Ok(())
}

/// `raw` with userinfo, query, and fragment replaced by `[REDACTED]`, for `Debug` output and
/// error messages.
pub(crate) fn redact_url(raw: &str) -> String {
    let Ok(parsed) = url::Url::parse(raw) else {
        return "[INVALID_URL]".to_owned();
    };
    let mut out = format!("{}://", parsed.scheme());
    if !parsed.username().is_empty() || parsed.password().is_some() {
        out.push_str(REDACTED);
        out.push('@');
    }
    if let Some(host) = parsed.host_str() {
        out.push_str(host);
    }
    if let Some(port) = parsed.port() {
        out.push_str(&format!(":{port}"));
    }
    out.push_str(parsed.path());
    if parsed.query().is_some() {
        out.push('?');
        out.push_str(REDACTED);
    }
    if parsed.fragment().is_some() {
        out.push('#');
        out.push_str(REDACTED);
    }
    out
}

/// Bytes that end a URL or path token in an error message.
fn ends_token(c: char) -> bool {
    c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '`')
}

/// Replaces every `scheme://` URL in `text` (any RFC 3986 scheme: an ASCII letter followed by
/// letters, digits, `+`, `-`, or `.`) with [`redact_url`]'s form.
fn redact_urls_in_text(text: &str) -> String {
    let is_scheme_byte = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.');
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut search = 0;
    while let Some(found) = text[search..].find("://") {
        let colon = search + found;
        let mut start = colon;
        while start > copied && is_scheme_byte(bytes[start - 1]) {
            start -= 1;
        }
        while start < colon && !bytes[start].is_ascii_alphabetic() {
            start += 1;
        }
        if start == colon {
            search = colon + 3;
            continue;
        }
        let end = text[colon..]
            .find(ends_token)
            .map_or(text.len(), |p| colon + p);
        out.push_str(&text[copied..start]);
        out.push_str(&redact_url(&text[start..end]));
        copied = end;
        search = end.max(colon + 3);
    }
    out.push_str(&text[copied..]);
    out
}

/// Replaces the `?query` and `#fragment` tails of tokens that are not URLs, such as a relative
/// asset path `../pkg?tok=x#frag`, with `[REDACTED]`. A trailing `?` or `#` with nothing after
/// it is left alone.
fn redact_relative_tails(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let token_len = rest.find(ends_token).unwrap_or(rest.len());
        let (token, after) = rest.split_at(token_len);
        out.push_str(&redact_token_tail(token));
        let sep_len = after.chars().next().map_or(0, char::len_utf8);
        out.push_str(&after[..sep_len]);
        rest = &after[sep_len..];
    }
    out
}

fn redact_token_tail(token: &str) -> String {
    if token.contains("://") {
        return token.to_owned();
    }
    let Some(mark) = token.find(['?', '#']) else {
        return token.to_owned();
    };
    if mark + 1 == token.len() {
        return token.to_owned();
    }
    let mut out = token[..mark].to_owned();
    let tail = &token[mark..];
    if tail.starts_with('?') {
        out.push('?');
        out.push_str(REDACTED);
    }
    if tail.contains('#') {
        out.push('#');
        out.push_str(REDACTED);
    }
    out
}

/// An error message from `rune-update` with URLs, query strings, fragments, and secrets
/// removed.
fn sanitize_detail(message: &str) -> String {
    redact_str(&redact_relative_tails(&redact_urls_in_text(message)))
}

fn update_error(context: &str, err: &UpdateError) -> PlatformError {
    let detail = match err.kind() {
        UpdateErrorKind::DowngradeRejected { current, offered } => {
            format!("release sequence rollback rejected ({offered} < {current})")
        }
        UpdateErrorKind::EquivocationRejected { sequence } => {
            format!("release sequence {sequence} was already used for a different payload")
        }
        _ => sanitize_detail(&err.to_string()),
    };
    PlatformError::Backend(format!("{context}: {detail}"))
}

fn io_error(context: &str, err: &io::Error) -> PlatformError {
    PlatformError::Backend(format!("{context} failed: {:?}", err.kind()))
}

fn payload_error(err: &io::Error) -> PlatformError {
    PlatformError::Backend(format!(
        "update payload rejected: {}",
        sanitize_detail(&err.to_string())
    ))
}

/// Strict SemVer 2.0.0: `MAJOR.MINOR.PATCH` without leading zeros, then optional
/// `-prerelease` and `+build` dot-separated identifiers of ASCII letters, digits, and `-`.
fn is_semver(version: &str) -> bool {
    let (rest, build) = match version.split_once('+') {
        Some((rest, build)) => (rest, Some(build)),
        None => (version, None),
    };
    let (core, pre) = match rest.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (rest, None),
    };
    let numeric = |s: &str| {
        !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && (s == "0" || !s.starts_with('0'))
    };
    let core_number = |s: &str| numeric(s) && s.parse::<u64>().is_ok();
    let identifier =
        |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3 || !parts.iter().all(|p| core_number(p)) {
        return false;
    }
    if let Some(pre) = pre
        && !pre
            .split('.')
            .all(|id| identifier(id) && (!id.bytes().all(|b| b.is_ascii_digit()) || numeric(id)))
    {
        return false;
    }
    build.is_none_or(|b| b.split('.').all(identifier))
}

fn is_safe_channel(channel: &str) -> bool {
    !channel.is_empty()
        && channel.len() <= MAX_CHANNEL_LEN
        && !channel.starts_with('.')
        && channel
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

/// `piluz-update-<version>-<target_key>`, keeping only ASCII letters, digits, `.`, `-`, and
/// `_` so the name cannot contain a path separator or be `.` or `..`.
fn artifact_file_name(version: &str, target_key: &str) -> String {
    fn clean(part: &str) -> String {
        let cleaned: String = part
            .chars()
            .take(MAX_NAME_COMPONENT_LEN)
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        if cleaned.is_empty() {
            "_".to_owned()
        } else {
            cleaned
        }
    }
    format!("piluz-update-{}-{}", clean(version), clean(target_key))
}

/// Parses a 32-byte Ed25519 public key written as 64 hex digits or standard base64.
fn parse_public_key(raw: &str) -> Option<[u8; 32]> {
    let raw = raw.trim();
    let bytes = if raw.len() == 64 && raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        decode_hex(raw)?
    } else {
        decode_base64(raw)?
    };
    bytes.try_into().ok()
}

fn decode_hex(raw: &str) -> Option<Vec<u8>> {
    let nibble = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    raw.as_bytes()
        .chunks(2)
        .map(|pair| match pair {
            [hi, lo] => Some((nibble(*hi)? << 4) | nibble(*lo)?),
            _ => None,
        })
        .collect()
}

/// Decodes canonical standard-alphabet base64, with or without `=` padding.
fn decode_base64(raw: &str) -> Option<Vec<u8>> {
    let sextet = |b: u8| -> Option<u32> {
        Some(match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    };
    let unpadded = raw.trim_end_matches('=');
    let padding = raw.len() - unpadded.len();
    if padding > 2 || (padding > 0 && !raw.len().is_multiple_of(4)) {
        return None;
    }
    if unpadded.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(unpadded.len() * 3 / 4);
    for chunk in unpadded.as_bytes().chunks(4) {
        let mut acc = 0u32;
        for &b in chunk {
            acc = (acc << 6) | sextet(b)?;
        }
        match chunk.len() {
            4 => out.extend_from_slice(&[(acc >> 16) as u8, (acc >> 8) as u8, acc as u8]),
            3 => {
                if acc & 0b11 != 0 {
                    return None;
                }
                out.extend_from_slice(&[(acc >> 10) as u8, (acc >> 2) as u8]);
            }
            2 => {
                if acc & 0b1111 != 0 {
                    return None;
                }
                out.push((acc >> 4) as u8);
            }
            _ => return None,
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::io::Cursor;

    use rune_update::packaging::manifest::{
        Ed25519Keypair, ManifestBuildInput, TargetArtifactInput, build_and_sign_manifest,
        generate_keypair, sha256_checksum,
    };

    use super::*;

    const MANIFEST_URL: &str = "https://piluz.test/stable/latest.json";
    const ASSET_URL: &str = "https://updates.piluz.test/stable/piluz-1.2.0.tar.zst";
    const APP: &str = "piluz";
    const ARTIFACT: &str = "piluz-desktop";
    const CHANNEL: &str = "stable";

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Serves fixed bodies by URL and records every requested URL.
    #[derive(Default)]
    struct FakeTransport {
        routes: Mutex<HashMap<String, Vec<u8>>>,
        requests: Mutex<Vec<String>>,
        /// Runs once, inside the next `get`, to simulate work racing a download.
        on_get: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    }

    impl FakeTransport {
        fn serve(&self, url: &str, body: impl Into<Vec<u8>>) {
            if let Ok(mut routes) = self.routes.lock() {
                routes.insert(url.to_owned(), body.into());
            }
        }

        fn requested(&self, url: &str) -> bool {
            self.requests
                .lock()
                .map(|r| r.iter().any(|u| u == url))
                .unwrap_or(false)
        }
    }

    impl Transport for FakeTransport {
        fn get(&self, req: &HttpRequest) -> Result<HttpResponse, TransportError> {
            if let Ok(mut requests) = self.requests.lock() {
                requests.push(req.url.clone());
            }
            let hook = self.on_get.lock().ok().and_then(|mut h| h.take());
            if let Some(hook) = hook {
                hook();
            }
            let body = self
                .routes
                .lock()
                .map_err(|_| TransportError::Io("poisoned".into()))?
                .get(&req.url)
                .cloned();
            Ok(match body {
                Some(body) => HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: Box::new(Cursor::new(body)),
                },
                None => HttpResponse {
                    status: 404,
                    headers: Vec::new(),
                    body: Box::new(io::empty()),
                },
            })
        }
    }

    fn target_key() -> &'static str {
        current_platform()
            .map(TargetPlatform::target_key)
            .unwrap_or("linux-x86_64")
    }

    fn payload() -> Vec<u8> {
        (0..4096u32).map(|i| (i * 31 % 251) as u8).collect()
    }

    fn release(sequence: u64, version: &str, asset_url: &str, body: &[u8]) -> ManifestBuildInput {
        ManifestBuildInput {
            app: APP.into(),
            artifact: ARTIFACT.into(),
            channel: CHANNEL.into(),
            sequence,
            version: version.into(),
            rollout_percent: 100,
            required: false,
            notes: Some("https://piluz.test/releases/1.2.0".into()),
            targets: vec![TargetArtifactInput {
                target_key: target_key().into(),
                url: asset_url.into(),
                size: body.len() as u64,
                checksum: sha256_checksum(body),
                patches: Vec::new(),
            }],
        }
    }

    fn signed(input: &ManifestBuildInput, key: &Ed25519Keypair) -> Result<String, UpdateError> {
        build_and_sign_manifest(input, Some(key.secret_key()))
    }

    struct Harness {
        _dir: tempfile::TempDir,
        downloads: PathBuf,
        state_path: PathBuf,
        transport: Arc<FakeTransport>,
        updater: RuneUpdater,
    }

    fn harness(key: &Ed25519Keypair) -> Result<Harness, Box<dyn std::error::Error>> {
        harness_with(key, MANIFEST_URL, false)
    }

    fn harness_with(
        key: &Ed25519Keypair,
        manifest_url: &str,
        allow_loopback_http: bool,
    ) -> Result<Harness, Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let state_path = dir.path().join("state").join("update_state.json");
        let downloads = dir.path().join("downloads");
        let transport = Arc::new(FakeTransport::default());
        let updater = RuneUpdater::new(
            config(key, manifest_url, &state_path, allow_loopback_http),
            transport.clone(),
        )?;
        Ok(Harness {
            _dir: dir,
            downloads,
            state_path,
            transport,
            updater,
        })
    }

    fn config(
        key: &Ed25519Keypair,
        manifest_url: &str,
        state_path: &Path,
        allow_loopback_http: bool,
    ) -> UpdateConfig {
        UpdateConfig {
            manifest_url: manifest_url.into(),
            current_version: "1.0.0".into(),
            channel: CHANNEL.into(),
            app_name: APP.into(),
            artifact_name: ARTIFACT.into(),
            public_keys: vec![key.public_key_base64()],
            state_path: state_path.to_owned(),
            allow_loopback_http,
            install_override: None,
        }
    }

    fn err_text<T: fmt::Debug>(result: Result<T, PlatformError>) -> String {
        match result {
            Ok(v) => panic!("expected an error, got {v:?}"),
            Err(e) => e.to_string(),
        }
    }

    fn dir_entries(dir: &Path) -> Vec<String> {
        fs::read_dir(dir)
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn valid_signed_manifest_downloads_verified_payload() -> TestResult {
        let key = generate_keypair()?;
        let h = harness(&key)?;
        let body = payload();
        h.transport.serve(
            MANIFEST_URL,
            signed(&release(5, "1.2.0", ASSET_URL, &body), &key)?,
        );
        h.transport.serve(ASSET_URL, body.clone());

        let update = h.updater.check_verified()?.ok_or("expected an update")?;
        assert_eq!(update.info.version, "1.2.0");
        assert_eq!(
            update.info.notes_url.as_deref(),
            Some("https://piluz.test/releases/1.2.0")
        );
        assert_eq!(update.sequence, 5);
        assert_eq!(update.asset_url, ASSET_URL);
        assert_eq!(update.size_bytes, body.len() as u64);
        assert_eq!(update.sha256_hex, sha256_checksum(&body).to_hex());
        assert_eq!(update.target_key, target_key());
        // Checking does not advance the stored sequence.
        assert!(!h.state_path.exists());

        let path = h.updater.download_and_verify(&update, &h.downloads)?;
        assert_eq!(fs::read(&path)?, body);
        assert_eq!(path.parent(), Some(h.downloads.as_path()));
        assert_eq!(
            dir_entries(&h.downloads),
            vec![format!("piluz-update-1.2.0-{}", target_key())]
        );
        let state: serde_json::Value = serde_json::from_slice(&fs::read(&h.state_path)?)?;
        assert_eq!(state["last_sequence"], 5);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o600);
            assert_eq!(
                fs::metadata(&h.state_path)?.permissions().mode() & 0o777,
                0o600
            );
        }

        // The trait method reports the same release.
        let info = h.updater.check_for_updates()?.ok_or("expected an update")?;
        assert_eq!(info.version, "1.2.0");
        Ok(())
    }

    #[test]
    fn current_or_older_version_is_up_to_date() -> TestResult {
        let key = generate_keypair()?;
        let h = harness(&key)?;
        let body = payload();
        for version in ["1.0.0", "0.9.9", "1.0.0-rc.1"] {
            h.transport.serve(
                MANIFEST_URL,
                signed(&release(5, version, ASSET_URL, &body), &key)?,
            );
            assert_eq!(h.updater.check_verified()?, None, "{version}");
            assert_eq!(h.updater.check_for_updates()?, None, "{version}");
        }
        assert!(!h.transport.requested(ASSET_URL));
        Ok(())
    }

    #[test]
    fn tampered_signature_is_rejected() -> TestResult {
        let key = generate_keypair()?;
        let other = generate_keypair()?;
        let h = harness(&key)?;
        let body = payload();
        let input = release(5, "1.2.0", ASSET_URL, &body);

        // Signed by a key the updater does not trust.
        h.transport.serve(MANIFEST_URL, signed(&input, &other)?);
        let err = err_text(h.updater.check_verified());
        assert!(err.contains("signature verification failed"), "{err}");

        // Signed by the trusted key, then a signed field is changed.
        let mut doc: serde_json::Value = serde_json::from_str(&signed(&input, &key)?)?;
        doc["release"]["version"] = "1.3.0".into();
        h.transport.serve(MANIFEST_URL, doc.to_string());
        let err = err_text(h.updater.check_verified());
        assert!(err.contains("signature verification failed"), "{err}");

        // The signature itself is altered.
        let mut doc: serde_json::Value = serde_json::from_str(&signed(&input, &key)?)?;
        let sig = doc["release"]["targets"][target_key()]["signature"]
            .as_str()
            .ok_or("signature missing")?
            .to_owned();
        let flipped = if sig.starts_with('A') { "B" } else { "A" };
        doc["release"]["targets"][target_key()]["signature"] =
            format!("{flipped}{}", &sig[1..]).into();
        h.transport.serve(MANIFEST_URL, doc.to_string());
        assert!(h.updater.check_verified().is_err());
        assert!(!h.transport.requested(ASSET_URL));
        Ok(())
    }

    #[test]
    fn unsigned_manifest_is_rejected() -> TestResult {
        let key = generate_keypair()?;
        let h = harness(&key)?;
        let body = payload();
        let unsigned = build_and_sign_manifest(&release(5, "1.2.0", ASSET_URL, &body), None)?;
        h.transport.serve(MANIFEST_URL, unsigned);
        let err = err_text(h.updater.check_verified());
        assert!(err.contains("missing required Ed25519 signature"), "{err}");
        assert!(h.updater.check_for_updates().is_err());
        Ok(())
    }

    #[test]
    fn rollback_sequence_is_rejected() -> TestResult {
        let key = generate_keypair()?;
        let h = harness(&key)?;
        let body = payload();
        h.transport.serve(
            MANIFEST_URL,
            signed(&release(7, "1.2.0", ASSET_URL, &body), &key)?,
        );
        h.transport.serve(ASSET_URL, body.clone());
        let update = h.updater.check_verified()?.ok_or("expected an update")?;
        h.updater.download_and_verify(&update, &h.downloads)?;

        // A validly signed, newer version with a lower sequence.
        let newer = b"newer payload".to_vec();
        h.transport.serve(
            MANIFEST_URL,
            signed(&release(6, "1.3.0", ASSET_URL, &newer), &key)?,
        );
        let err = err_text(h.updater.check_verified());
        assert!(err.contains("rollback rejected (6 < 7)"), "{err}");

        // The same sequence reused for a different payload.
        h.transport.serve(
            MANIFEST_URL,
            signed(&release(7, "1.3.0", ASSET_URL, &newer), &key)?,
        );
        let err = err_text(h.updater.check_verified());
        assert!(err.contains("sequence 7 was already used"), "{err}");

        // A stale VerifiedUpdate cannot be downloaded past the stored sequence either.
        let stale = VerifiedUpdate {
            sequence: 3,
            ..update
        };
        let err = err_text(h.updater.download_and_verify(&stale, &h.downloads));
        assert!(err.contains("rollback rejected (3 < 7)"), "{err}");

        // A higher sequence is accepted.
        h.transport.serve(
            MANIFEST_URL,
            signed(&release(8, "1.3.0", ASSET_URL, &newer), &key)?,
        );
        assert!(h.updater.check_verified()?.is_some());
        Ok(())
    }

    #[test]
    fn tampered_payload_is_rejected_before_promotion() -> TestResult {
        let key = generate_keypair()?;
        let h = harness(&key)?;
        let body = payload();
        h.transport.serve(
            MANIFEST_URL,
            signed(&release(5, "1.2.0", ASSET_URL, &body), &key)?,
        );
        let update = h.updater.check_verified()?.ok_or("expected an update")?;

        let mut flipped = body.clone();
        flipped[1234] ^= 0x01;
        let mut short = body.clone();
        short.pop();
        let mut long = body.clone();
        long.push(0);
        for (name, served) in [("flipped", flipped), ("short", short), ("long", long)] {
            h.transport.serve(ASSET_URL, served);
            let err = err_text(h.updater.download_and_verify(&update, &h.downloads));
            assert!(err.contains("update payload rejected"), "{name}: {err}");
            assert_eq!(dir_entries(&h.downloads), Vec::<String>::new(), "{name}");
            assert!(!h.state_path.exists(), "{name}");
        }

        // A 404 leaves nothing behind either.
        h.transport.routes.lock().map_err(|_| "poisoned")?.clear();
        let err = err_text(h.updater.download_and_verify(&update, &h.downloads));
        assert!(err.contains("HTTP status 404"), "{err}");
        assert_eq!(dir_entries(&h.downloads), Vec::<String>::new());
        Ok(())
    }

    #[test]
    fn non_loopback_http_urls_are_rejected() -> TestResult {
        let key = generate_keypair()?;
        let dir = tempfile::tempdir()?;
        let state = dir.path().join("state.json");
        let transport: Arc<dyn Transport> = Arc::new(FakeTransport::default());

        for url in [
            "http://updates.piluz.test/latest.json",
            "http://127.0.0.1.evil.test/latest.json",
            "https://user:pass@updates.piluz.test/latest.json",
            "https://user@updates.piluz.test/latest.json",
            "ftp://updates.piluz.test/latest.json",
            "HTTPS://updates.piluz.test/latest.json",
            "https:///latest.json",
            "https://updates.piluz.test\\@evil.test/latest.json",
        ] {
            for allow in [false, true] {
                let err = err_text(RuneUpdater::new(
                    config(&key, url, &state, allow),
                    transport.clone(),
                ));
                assert!(
                    err.contains("update manifest URL must be https://"),
                    "{url}: {err}"
                );
                assert!(!err.contains("piluz.test"), "{err}");
            }
        }
        // Loopback http:// needs the opt-in and a debug build.
        let loopback = "http://127.0.0.1:8080/latest.json";
        assert!(
            RuneUpdater::new(config(&key, loopback, &state, false), transport.clone()).is_err()
        );
        assert_eq!(
            RuneUpdater::new(config(&key, loopback, &state, true), transport.clone()).is_ok(),
            cfg!(debug_assertions)
        );

        // A signed manifest pointing at a non-loopback http:// asset is rejected.
        let h = harness(&key)?;
        let body = payload();
        let http_asset = "http://cdn.piluz.test/piluz-1.2.0.tar.zst";
        h.transport.serve(
            MANIFEST_URL,
            signed(&release(5, "1.2.0", http_asset, &body), &key)?,
        );
        assert!(h.updater.check_verified().is_err());

        // A loopback asset without the opt-in is rejected even though rune-update allows it in
        // debug builds. In release builds rune-update rejects it first, with its own message.
        let loopback_asset = "http://127.0.0.1:8080/piluz-1.2.0.tar.zst";
        h.transport.serve(
            MANIFEST_URL,
            signed(&release(5, "1.2.0", loopback_asset, &body), &key)?,
        );
        let err = err_text(h.updater.check_verified());
        if cfg!(debug_assertions) {
            assert!(err.contains("update asset URL must be https://"), "{err}");
        }

        // download_and_verify re-checks the URL of a hand-built update.
        let forged = VerifiedUpdate {
            info: UpdateInfo {
                version: "1.2.0".into(),
                notes_url: None,
                blocked_after_rollback: false,
            },
            sequence: 5,
            asset_url: http_asset.into(),
            sha256_hex: sha256_checksum(&body).to_hex(),
            size_bytes: body.len() as u64,
            target_key: target_key().into(),
        };
        let err = err_text(h.updater.download_and_verify(&forged, &h.downloads));
        assert!(err.contains("update asset URL must be https://"), "{err}");
        assert!(!h.transport.requested(http_asset));
        Ok(())
    }

    #[test]
    fn release_builds_reject_loopback_http() {
        for url in [
            "http://127.0.0.1:8080/latest.json",
            "http://localhost/latest.json",
            "http://[::1]:8080/latest.json",
        ] {
            let check = |allow, debug_build| {
                validate_update_url_in_build(url, allow, debug_build, "update asset URL")
            };
            assert!(check(true, true).is_ok(), "{url}");
            assert!(check(false, true).is_err(), "{url}");
            assert!(check(false, false).is_err(), "{url}");
            let err = err_text(check(true, false));
            assert!(
                err.ends_with("update asset URL must be https:// without credentials"),
                "{err}"
            );
        }
        for debug_build in [false, true] {
            assert!(validate_update_url_in_build(ASSET_URL, true, debug_build, "x").is_ok());
        }
    }

    #[test]
    fn notes_urls_from_other_origins_are_dropped() -> TestResult {
        let key = generate_keypair()?;
        let h = harness(&key)?;
        let body = payload();
        let signed_notes = "https://piluz.test/releases/1.2.0";
        let manifest = signed(&release(5, "1.2.0", ASSET_URL, &body), &key)?;
        assert!(manifest.contains(signed_notes));
        for (notes, kept) in [
            (signed_notes, true),
            ("https://piluz.test:443/releases/1.2.0", true),
            ("https://evil.test/phish", false),
            ("https://piluz.test.evil.test/releases/1.2.0", false),
            ("https://notes.piluz.test/releases/1.2.0", false),
            ("https://piluz.test:8443/releases/1.2.0", false),
            ("http://piluz.test/releases/1.2.0", false),
            ("https://user@piluz.test/releases/1.2.0", false),
            ("javascript:alert(1)", false),
        ] {
            // Edited after signing: the signature does not cover `notes`.
            h.transport
                .serve(MANIFEST_URL, manifest.replace(signed_notes, notes));
            let update = h.updater.check_verified()?.ok_or("expected an update")?;
            assert_eq!(update.info.version, "1.2.0");
            assert_eq!(
                update.info.notes_url.as_deref(),
                kept.then_some(notes),
                "{notes}"
            );
        }
        Ok(())
    }

    #[test]
    fn loopback_http_works_when_allowed() -> TestResult {
        if !cfg!(debug_assertions) {
            return Ok(());
        }
        let key = generate_keypair()?;
        let manifest = "http://127.0.0.1:8080/stable/latest.json";
        let asset = "http://127.0.0.1:8080/stable/piluz-1.2.0.tar.zst";
        let h = harness_with(&key, manifest, true)?;
        let body = payload();
        h.transport
            .serve(manifest, signed(&release(5, "1.2.0", asset, &body), &key)?);
        h.transport.serve(asset, body.clone());
        let update = h.updater.check_verified()?.ok_or("expected an update")?;
        let path = h.updater.download_and_verify(&update, &h.downloads)?;
        assert_eq!(fs::read(path)?, body);
        Ok(())
    }

    #[test]
    fn construction_rejects_bad_keys_versions_and_channels() -> TestResult {
        let key = generate_keypair()?;
        let dir = tempfile::tempdir()?;
        let state = dir.path().join("state.json");
        let transport: Arc<dyn Transport> = Arc::new(FakeTransport::default());
        let base = config(&key, MANIFEST_URL, &state, false);

        let hex = UpdateConfig {
            public_keys: vec![key.public_key_hex()],
            ..base.clone()
        };
        assert!(RuneUpdater::new(hex, transport.clone()).is_ok());
        let unpadded = UpdateConfig {
            public_keys: vec![key.public_key_base64().trim_end_matches('=').to_owned()],
            ..base.clone()
        };
        assert!(RuneUpdater::new(unpadded, transport.clone()).is_ok());

        for bad in [
            "",
            "not base64!",
            "AAAA",
            &key.public_key_hex()[..62],
            &format!("{}00", key.public_key_hex()),
            &key.public_key_base64().replace('=', "A="),
        ] {
            let cfg = UpdateConfig {
                public_keys: vec![key.public_key_base64(), bad.to_owned()],
                ..base.clone()
            };
            let err = err_text(RuneUpdater::new(cfg, transport.clone()));
            assert!(err.contains("public key 1"), "{bad:?}: {err}");
        }
        let none = UpdateConfig {
            public_keys: Vec::new(),
            ..base.clone()
        };
        assert!(
            err_text(RuneUpdater::new(none, transport.clone())).contains("no update public keys")
        );

        for version in [
            "1.0", "v1.0.0", "01.0.0", "1.0.0-", "1.0.0-01", "1.0.0+", "x.y.z",
        ] {
            let cfg = UpdateConfig {
                current_version: version.into(),
                ..base.clone()
            };
            assert!(
                RuneUpdater::new(cfg, transport.clone()).is_err(),
                "{version}"
            );
        }
        for version in ["0.0.0", "1.2.3-rc.1", "1.2.3-alpha-2+build.5", "10.20.30"] {
            assert!(is_semver(version), "{version}");
        }

        for channel in [
            "",
            "..",
            ".hidden",
            "a/b",
            "a\\b",
            "stable\n",
            &"c".repeat(65),
        ] {
            let cfg = UpdateConfig {
                channel: channel.into(),
                ..base.clone()
            };
            assert!(
                RuneUpdater::new(cfg, transport.clone()).is_err(),
                "{channel:?}"
            );
        }
        for name in ["", "  ", "a\0b"] {
            let cfg = UpdateConfig {
                app_name: name.into(),
                ..base.clone()
            };
            assert!(
                RuneUpdater::new(cfg, transport.clone()).is_err(),
                "{name:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn corrupt_state_fails_closed() -> TestResult {
        let key = generate_keypair()?;
        let h = harness(&key)?;
        let body = payload();
        h.transport.serve(
            MANIFEST_URL,
            signed(&release(5, "1.2.0", ASSET_URL, &body), &key)?,
        );
        fs::create_dir_all(h.state_path.parent().ok_or("no parent")?)?;
        fs::write(&h.state_path, b"{not json")?;
        let err = err_text(h.updater.check_verified());
        assert!(err.contains("update state file is corrupt"), "{err}");
        Ok(())
    }

    #[test]
    fn file_names_ignore_path_syntax() {
        assert_eq!(
            artifact_file_name("1.2.0", "linux-x86_64"),
            "piluz-update-1.2.0-linux-x86_64"
        );
        let name = artifact_file_name("../../etc/passwd", "..\\..\\x/y");
        assert!(!name.contains('/') && !name.contains('\\'), "{name}");
        assert!(name.starts_with("piluz-update-"));
        assert_eq!(artifact_file_name("", ""), "piluz-update-_-_");
        assert!(artifact_file_name(&"9".repeat(500), "k").len() < 100);
    }

    #[test]
    fn debug_output_hides_state_path_and_url_secrets() -> TestResult {
        let key = generate_keypair()?;
        let secret_path = PathBuf::from("/home/someone/.local/share/piluz/update_state.json");
        let leaks = [
            "hunter2",
            "user",
            "s3cret",
            "token",
            "frag",
            "someone",
            "update_state",
        ];
        let assert_hidden = |shown: &str| {
            for leak in leaks {
                assert!(!shown.contains(leak), "{leak} leaked in {shown}");
            }
        };

        let cfg = UpdateConfig {
            manifest_url:
                "https://user:hunter2@updates.piluz.test:8443/latest.json?token=s3cret#frag".into(),
            state_path: secret_path.clone(),
            ..config(&key, MANIFEST_URL, Path::new("/x"), false)
        };
        let shown = format!("{cfg:?}");
        assert_hidden(&shown);
        assert!(
            shown.contains(
                "https://[REDACTED]@updates.piluz.test:8443/latest.json?[REDACTED]#[REDACTED]"
            ),
            "{shown}"
        );
        assert!(!shown.contains(&key.public_key_base64()));

        // new() refuses userinfo, but a query and fragment are allowed and must stay hidden.
        let updater = RuneUpdater::new(
            UpdateConfig {
                manifest_url: "https://updates.piluz.test/latest.json?token=s3cret#frag".into(),
                state_path: secret_path,
                ..config(&key, MANIFEST_URL, Path::new("/x"), false)
            },
            Arc::new(FakeTransport::default()),
        )?;
        let shown = format!("{updater:?}");
        assert_hidden(&shown);
        assert!(
            shown.contains("https://updates.piluz.test/latest.json?[REDACTED]#[REDACTED]"),
            "{shown}"
        );

        let info = UpdateInfo {
            version: "1.2.0".into(),
            notes_url: Some("https://user:hunter2@piluz.test/notes?token=s3cret#frag".into()),
            blocked_after_rollback: false,
        };
        let shown = format!("{info:?}");
        assert_hidden(&shown);
        assert!(
            shown.contains("https://[REDACTED]@piluz.test/notes?[REDACTED]#[REDACTED]"),
            "{shown}"
        );

        let update = VerifiedUpdate {
            info,
            sequence: 5,
            asset_url: "https://user:hunter2@cdn.piluz.test/p.tar.zst?token=s3cret#frag".into(),
            sha256_hex: "00".repeat(32),
            size_bytes: 1,
            target_key: target_key().into(),
        };
        let shown = format!("{update:?}");
        assert_hidden(&shown);
        assert!(
            shown.contains("https://[REDACTED]@cdn.piluz.test/p.tar.zst?[REDACTED]#[REDACTED]"),
            "{shown}"
        );

        let msg = sanitize_detail("refusing insecure manifest URL: http://a:b@h.test/p?q=1 end");
        assert_eq!(
            msg,
            "refusing insecure manifest URL: http://[REDACTED]@h.test/p?[REDACTED] end"
        );
        Ok(())
    }

    #[test]
    fn error_details_hide_any_scheme_and_relative_tails() {
        let msg = sanitize_detail(
            "refusing insecure or invalid asset URL: ftp://alice:hunter2@files/pkg.tar.zst?tok=xyz#frag",
        );
        assert_eq!(
            msg,
            "refusing insecure or invalid asset URL: ftp://[REDACTED]@files/pkg.tar.zst?[REDACTED]#[REDACTED]"
        );
        let msg = sanitize_detail("refusing traversal in asset URL: ../pkg?tok=xyz#frag");
        assert_eq!(
            msg,
            "refusing traversal in asset URL: ../pkg?[REDACTED]#[REDACTED]"
        );
        let msg = sanitize_detail("bad asset \"pkg#frag\" and s3+x.y://u:p@h/x?y=1, done?");
        assert_eq!(
            msg,
            "bad asset \"pkg#[REDACTED]\" and s3+x.y://[REDACTED]@h/x?[REDACTED] done?"
        );
        for leak in ["hunter2", "tok=", "xyz", "frag", "alice"] {
            assert!(!msg.contains(leak), "{leak}");
        }
        // A scheme must start with a letter, and text without URLs is unchanged.
        assert_eq!(
            redact_urls_in_text("odd 1://x?y and ://z"),
            "odd 1://x?y and ://z"
        );
        assert_eq!(sanitize_detail("plain words."), "plain words.");
    }

    #[test]
    fn overflowing_versions_and_zero_sequences_are_rejected() -> TestResult {
        assert!(is_semver("18446744073709551615.0.0"));
        for version in [
            "18446744073709551616.0.0",
            "0.18446744073709551616.0",
            "0.0.99999999999999999999",
        ] {
            assert!(!is_semver(version), "{version}");
        }

        let key = generate_keypair()?;
        let dir = tempfile::tempdir()?;
        let state = dir.path().join("state.json");
        let cfg = UpdateConfig {
            current_version: "18446744073709551616.0.0".into(),
            ..config(&key, MANIFEST_URL, &state, false)
        };
        assert!(RuneUpdater::new(cfg, Arc::new(FakeTransport::default())).is_err());

        let h = harness(&key)?;
        let body = payload();
        let huge = "18446744073709551616.0.0";
        h.transport.serve(
            MANIFEST_URL,
            signed(&release(5, huge, ASSET_URL, &body), &key)?,
        );
        let err = err_text(h.updater.check_verified());
        assert!(err.contains("release version is not SemVer"), "{err}");

        h.transport.serve(
            MANIFEST_URL,
            signed(&release(0, "1.2.0", ASSET_URL, &body), &key)?,
        );
        let err = err_text(h.updater.check_verified());
        assert!(err.contains("release sequence is zero"), "{err}");

        h.transport.serve(ASSET_URL, body.clone());
        let zero = VerifiedUpdate {
            info: UpdateInfo {
                version: "1.2.0".into(),
                notes_url: None,
                blocked_after_rollback: false,
            },
            sequence: 0,
            asset_url: ASSET_URL.into(),
            sha256_hex: sha256_checksum(&body).to_hex(),
            size_bytes: body.len() as u64,
            target_key: target_key().into(),
        };
        let err = err_text(h.updater.download_and_verify(&zero, &h.downloads));
        assert!(err.contains("release sequence is zero"), "{err}");
        assert!(!h.transport.requested(ASSET_URL));
        Ok(())
    }

    #[test]
    fn sequence_recorded_during_download_is_not_rolled_back() -> TestResult {
        let key = generate_keypair()?;
        let h = harness(&key)?;
        let body = payload();
        h.transport.serve(
            MANIFEST_URL,
            signed(&release(5, "1.2.0", ASSET_URL, &body), &key)?,
        );
        h.transport.serve(ASSET_URL, body.clone());
        let update = h.updater.check_verified()?.ok_or("expected an update")?;

        // While the payload is being fetched, another download records sequence 9.
        let state_path = h.state_path.clone();
        let newer = br#"{"last_sequence":9,"last_digest":"sha256:abc"}"#;
        *h.transport.on_get.lock().map_err(|_| "poisoned")? = Some(Box::new(move || {
            let _ = write_private_atomic(&state_path, newer);
        }));

        let err = err_text(h.updater.download_and_verify(&update, &h.downloads));
        assert!(err.contains("rollback rejected (5 < 9)"), "{err}");
        assert_eq!(fs::read(&h.state_path)?, newer);
        assert_eq!(dir_entries(&h.downloads), Vec::<String>::new());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_or_oversized_state_is_refused() -> TestResult {
        let key = generate_keypair()?;
        let h = harness(&key)?;
        let body = payload();
        h.transport.serve(
            MANIFEST_URL,
            signed(&release(5, "1.2.0", ASSET_URL, &body), &key)?,
        );
        let state_dir = h.state_path.parent().ok_or("no parent")?;
        fs::create_dir_all(state_dir)?;

        let elsewhere = state_dir.join("elsewhere.json");
        fs::write(
            &elsewhere,
            br#"{"last_sequence":1,"last_digest":"sha256:abc"}"#,
        )?;
        std::os::unix::fs::symlink(&elsewhere, &h.state_path)?;
        let err = err_text(h.updater.check_verified());
        assert!(err.contains("reading update state failed"), "{err}");

        fs::remove_file(&h.state_path)?;
        fs::write(
            &h.state_path,
            vec![b' '; MAX_PRIVATE_FILE_BYTES as usize + 1],
        )?;
        let err = err_text(h.updater.check_verified());
        assert!(
            err.contains("reading update state failed: InvalidData"),
            "{err}"
        );
        Ok(())
    }

    #[test]
    fn memory_updater_shares_state_across_clones() -> Result<(), PlatformError> {
        let updater = MemoryUpdater::new();
        let clone = updater.clone();
        assert_eq!(updater.check_for_updates()?, None);
        let info = UpdateInfo {
            version: "2.0.0".into(),
            notes_url: None,
            blocked_after_rollback: false,
        };
        clone.set_update(Some(info.clone()))?;
        assert_eq!(updater.check_for_updates()?, Some(info.clone()));
        assert_eq!(clone.check_count(), 2);
        assert_eq!(
            MemoryUpdater::with_update(info.clone()).check_for_updates()?,
            Some(info)
        );
        let shared: Arc<dyn Updater> = Arc::new(updater);
        std::thread::spawn(move || shared.check_for_updates())
            .join()
            .ok();
        assert_eq!(clone.check_count(), 3);
        Ok(())
    }

    #[test]
    fn loopback_http_manifest_still_drops_http_notes_and_rejects_uppercase_scheme() -> TestResult {
        if !cfg!(debug_assertions) {
            return Ok(());
        }
        let key = generate_keypair()?;
        let manifest = "http://127.0.0.1:8080/stable/latest.json";
        let asset = "http://127.0.0.1:8080/stable/piluz-1.2.0.tar.zst";
        let h = harness_with(&key, manifest, true)?;
        let body = payload();
        let mut rel = release(5, "1.2.0", asset, &body);
        rel.notes = Some("http://127.0.0.1:8080/notes".to_owned());
        h.transport.serve(manifest, signed(&rel, &key)?);
        let found = h.updater.check_verified()?;
        assert_eq!(found.and_then(|u| u.info.notes_url), None);
        assert!(
            validate_update_url("HTTPS://updates.piluz.test/a.json", false, "manifest").is_err()
        );
        Ok(())
    }
}
