//! OS integration seams for Piluz: secret storage, notifications, tray badge, URL schemes,
//! updates, and the redacting `tracing` setup every binary installs at startup.
//!
//! Real backends wrap Rune's shell crates at the pinned revision. [`RuneSecretStore`] is the OS
//! keychain backend, [`RuneNotifier`] posts system notifications ([`default_notifier`] adds a
//! reply box on Linux where the notification server has one), and [`RuneTrayController`] sets the
//! app-wide unread badge. [`MemorySecretStore`], [`MemoryNotifier`], and
//! [`MemoryTrayController`] serve headless runs and unit tests. [`RuneUpdater`] checks for,
//! downloads and installs signed releases through `rune-update`, with [`MemoryUpdater`] for tests.
//! [`UrlSchemeConsentStore`] records whether the user opted into the `zulip://` SSO scheme, and
//! [`MemoryDeepLinkHandler`] records scheme registrations in tests. [`open_external_url`] opens
//! web links on Windows.

pub mod deeplink;
mod fsutil;
pub mod logging;
pub mod notify;
mod open_url;
pub mod paths;
pub mod secrets;
pub mod tray;
pub mod updater;

pub use deeplink::{
    MemoryDeepLinkHandler, PILUZ_URL_SCHEME, URL_SCHEME_CONSENT_FILE, UrlSchemeConsent,
    UrlSchemeConsentStore, ZULIP_SSO_URL_SCHEME,
};
pub use notify::{
    APP_IDENTITY_ID, DeepLinkTarget, MemoryNotifier, NotificationReply, RuneNotifier, app_focused,
    bring_to_front, default_notifier, format_deep_link, install_click_handler,
    install_reply_handler, parse_deep_link,
};
pub use open_url::open_external_url;
pub use paths::{default_data_dir, default_downloads_dir, resolve_download_dir};
pub use secrets::{
    RuneSecretStore, SECRET_SERVICE_NAME, StoredCredentials, default_secret_store,
    load_credentials, store_credentials,
};
pub use tray::{MemoryTrayController, RuneTrayController, default_tray_controller};
pub use updater::{
    InstallOverride, MemoryUpdater, RuneUpdater, StageCancel, StageProgress, StageStep,
    UpdateConfig, VerifiedUpdate,
};

use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;

/// Errors raised by platform backends.
#[derive(Debug, thiserror::Error)]
pub enum PlatformError {
    /// The current OS, session, or packaging cannot provide this service.
    #[error("platform service unavailable: {0}")]
    Unavailable(&'static str),
    /// The OS backend reported a failure. The message never contains secret material.
    #[error("platform backend failed: {0}")]
    Backend(String),
    /// A global `tracing` subscriber could not be installed.
    #[error("logging setup failed: {0}")]
    Logging(String),
    /// A lock guarding in-process state was poisoned by a panicking thread.
    #[error("platform state lock poisoned")]
    Poisoned,
    /// The release was installed before, did not start, and was rolled back.
    #[error("update not installed: this release did not start the last time it was installed")]
    UpdateRolledBack,
    /// The caller cancelled [`Updater::stage_update`].
    #[error("update cancelled")]
    UpdateCancelled,
}

/// Stores Account API keys in the OS keychain.
///
/// Real implementations block on OS calls, so callers must run them off the UI thread.
pub trait SecretStore: Send + Sync {
    /// Reads the secret stored for `account_id`, if any.
    fn get(&self, account_id: &str) -> Result<Option<String>, PlatformError>;
    /// Stores or replaces the secret for `account_id`.
    fn set(&self, account_id: &str, secret: &str) -> Result<(), PlatformError>;
    /// Removes the secret for `account_id`. Deleting a missing entry succeeds.
    fn delete(&self, account_id: &str) -> Result<(), PlatformError>;
}

/// A desktop notification. Callers decide what goes in `body`; message bodies should only be
/// included when the user has opted into notification previews.
#[derive(Clone, PartialEq, Eq)]
pub struct NotificationRequest {
    pub title: String,
    pub body: String,
    /// A `piluz://` link opened when the user clicks the notification.
    pub deep_link: Option<String>,
    /// Replaces an earlier notification with the same tag, such as one per Conversation.
    pub tag: Option<String>,
    /// Labels the reply box of a notification whose `deep_link` names a Conversation, where the
    /// system has one. Without a label it is "Reply".
    pub reply_label: Option<String>,
}

impl fmt::Debug for NotificationRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NotificationRequest")
            .field("title", &"[REDACTED]")
            .field("body", &"[REDACTED]")
            .field("has_deep_link", &self.deep_link.is_some())
            .field("tag", &self.tag.as_ref().map(|_| "[REDACTED]"))
            .field("reply_label", &self.reply_label)
            .finish()
    }
}

/// Posts system notifications.
pub trait Notifier: Send + Sync {
    /// Whether notifications can be shown at all (macOS needs a bundled `.app`).
    fn is_available(&self) -> bool;
    fn notify(&self, req: NotificationRequest) -> Result<(), PlatformError>;
}

/// Controls the tray or dock badge.
pub trait TrayController: Send {
    fn set_badge_count(&mut self, count: u32) -> Result<(), PlatformError>;
}

/// Registers URL schemes (ADR 0005).
pub trait DeepLinkHandler: Send + Sync {
    /// Registers `piluz://` for notification clicks and internal links.
    fn register_piluz_scheme(&self) -> Result<(), PlatformError>;
    /// Registers `zulip://` for system-browser SSO. Only called after the user opts in, since
    /// the official Zulip desktop app may already own the scheme.
    fn register_zulip_sso_scheme_opt_in(&self) -> Result<(), PlatformError>;
}

/// A release newer than the running build.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct UpdateInfo {
    pub version: String,
    pub notes_url: Option<String>,
    /// This release was installed before, did not start, and was rolled back.
    /// [`Updater::stage_update`] refuses it with [`PlatformError::UpdateRolledBack`].
    pub blocked_after_rollback: bool,
}

impl fmt::Debug for UpdateInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UpdateInfo")
            .field("version", &self.version)
            .field(
                "notes_url",
                &self.notes_url.as_deref().map(updater::redact_url),
            )
            .field("blocked_after_rollback", &self.blocked_after_rollback)
            .finish()
    }
}

/// Checks for application updates and installs them.
///
/// Every method can block on the network, the file system, or another process, so callers must
/// run them off the UI thread.
pub trait Updater: Send + Sync {
    fn check_for_updates(&self) -> Result<Option<UpdateInfo>, PlatformError>;

    /// Whether [`Self::stage_update`] can install a release over the running copy. When false,
    /// the user has to install it by hand.
    fn can_self_update(&self) -> bool {
        false
    }

    /// Checks for a release again, downloads it, and prepares it next to the installed copy,
    /// which stays as it is. Calls `report` on the calling thread as it goes, and returns
    /// [`PlatformError::UpdateCancelled`] soon after `cancel` is set.
    fn stage_update(
        &self,
        _cancel: &StageCancel,
        _report: &dyn Fn(StageProgress),
    ) -> Result<UpdateInfo, PlatformError> {
        Err(PlatformError::Unavailable("in-app updates"))
    }

    /// Whether a staged release waits for [`Self::apply_staged_update`]. False while a staging or
    /// an apply runs.
    fn has_staged_update(&self) -> bool {
        false
    }

    /// Hands the staged release to a helper process that installs and starts it. After `Ok` the
    /// caller must quit soon: the helper waits for this process to exit, and gives up if it
    /// does not.
    fn apply_staged_update(&self) -> Result<(), PlatformError> {
        Err(PlatformError::Unavailable("in-app updates"))
    }
}

/// In-memory [`SecretStore`] for headless runs and tests. Contents vanish on drop.
#[derive(Default)]
pub struct MemorySecretStore {
    entries: Mutex<HashMap<String, String>>,
}

impl MemorySecretStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl fmt::Debug for MemorySecretStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let len = self.entries.lock().map(|e| e.len()).unwrap_or(0);
        f.debug_struct("MemorySecretStore")
            .field("entries", &len)
            .finish()
    }
}

impl SecretStore for MemorySecretStore {
    fn get(&self, account_id: &str) -> Result<Option<String>, PlatformError> {
        let entries = self.entries.lock().map_err(|_| PlatformError::Poisoned)?;
        Ok(entries.get(account_id).cloned())
    }

    fn set(&self, account_id: &str, secret: &str) -> Result<(), PlatformError> {
        let mut entries = self.entries.lock().map_err(|_| PlatformError::Poisoned)?;
        entries.insert(account_id.to_owned(), secret.to_owned());
        Ok(())
    }

    fn delete(&self, account_id: &str) -> Result<(), PlatformError> {
        let mut entries = self.entries.lock().map_err(|_| PlatformError::Poisoned)?;
        entries.remove(account_id);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_secret_store_round_trips() -> Result<(), PlatformError> {
        let store = MemorySecretStore::new();
        assert_eq!(store.get("a")?, None);
        store.set("a", "k1")?;
        assert_eq!(store.get("a")?.as_deref(), Some("k1"));
        store.delete("a")?;
        assert_eq!(store.get("a")?, None);
        store.delete("a")?;
        Ok(())
    }

    #[test]
    fn memory_secret_store_debug_hides_values() -> Result<(), PlatformError> {
        let store = MemorySecretStore::new();
        store.set("acct", "very-secret-key")?;
        let shown = format!("{store:?}");
        assert!(!shown.contains("very-secret-key"));
        assert!(!shown.contains("acct"));
        Ok(())
    }
}
