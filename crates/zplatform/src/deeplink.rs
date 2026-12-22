//! URL scheme names, the user's `zulip://` opt-in, and a recording [`DeepLinkHandler`] for tests.
//!
//! Piluz always owns `piluz://`. It registers `zulip://` for system-browser SSO only after the
//! user opts in, because the official Zulip desktop app may already own that scheme (ADR 0005).
//! [`UrlSchemeConsentStore`] keeps that choice in `<data_dir>/url_scheme_consent.json`, written
//! atomically and readable only by the owner on Unix.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::fsutil::{MAX_PRIVATE_FILE_BYTES, read_private_bounded, write_private_atomic};
use crate::logging::REDACTED;
use crate::{DeepLinkHandler, PlatformError};

/// Scheme for notification clicks and internal links.
pub const PILUZ_URL_SCHEME: &str = "piluz";
/// Scheme the Zulip server redirects to at the end of a desktop SSO login.
pub const ZULIP_SSO_URL_SCHEME: &str = "zulip";
/// File name of the consent record inside the data directory.
pub const URL_SCHEME_CONSENT_FILE: &str = "url_scheme_consent.json";

/// [`DeepLinkHandler`] that records which schemes were registered instead of touching the OS.
/// Clones share the record.
#[derive(Clone, Debug, Default)]
pub struct MemoryDeepLinkHandler {
    registered: Arc<Mutex<Vec<&'static str>>>,
}

impl MemoryDeepLinkHandler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Schemes registered so far, in call order, one entry per call.
    pub fn registrations(&self) -> Vec<&'static str> {
        self.registered
            .lock()
            .map(|r| r.clone())
            .unwrap_or_default()
    }

    /// Whether `scheme` has been registered at least once.
    pub fn is_registered(&self, scheme: &str) -> bool {
        self.registrations().contains(&scheme)
    }

    fn record(&self, scheme: &'static str) -> Result<(), PlatformError> {
        self.registered
            .lock()
            .map_err(|_| PlatformError::Poisoned)?
            .push(scheme);
        Ok(())
    }
}

impl DeepLinkHandler for MemoryDeepLinkHandler {
    fn register_piluz_scheme(&self) -> Result<(), PlatformError> {
        self.record(PILUZ_URL_SCHEME)
    }

    fn register_zulip_sso_scheme_opt_in(&self) -> Result<(), PlatformError> {
        self.record(ZULIP_SSO_URL_SCHEME)
    }
}

/// The user's choice about the `zulip://` SSO scheme.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UrlSchemeConsent {
    /// The user agreed to let Piluz register `zulip://`.
    pub zulip_sso_opt_in: bool,
    /// Opaque value for restoring the previous `zulip://` owner. Never formatted by `Debug`.
    pub restore_token: Option<String>,
}

impl fmt::Debug for UrlSchemeConsent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UrlSchemeConsent")
            .field("zulip_sso_opt_in", &self.zulip_sso_opt_in)
            .field(
                "restore_token",
                &self.restore_token.as_ref().map(|_| REDACTED),
            )
            .finish()
    }
}

/// Reads and writes [`UrlSchemeConsent`] as JSON in `<data_dir>/url_scheme_consent.json`.
///
/// Calls block on the file system, so callers must run them off the UI thread.
#[derive(Clone)]
pub struct UrlSchemeConsentStore {
    path: PathBuf,
}

impl fmt::Debug for UrlSchemeConsentStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UrlSchemeConsentStore")
            .finish_non_exhaustive()
    }
}

impl UrlSchemeConsentStore {
    /// A store for the consent file inside `data_dir`. Nothing is read or created yet.
    pub fn new(data_dir: &Path) -> Self {
        Self {
            path: data_dir.join(URL_SCHEME_CONSENT_FILE),
        }
    }

    /// Path of the consent file. Do not log it: it contains the user's home directory.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The stored consent, or the default (not opted in) when no file exists yet. A file that
    /// is a symlink or not a regular file, is over 64 KiB, or is not valid JSON is an error, so
    /// callers decide whether to fall back to the default.
    pub fn load(&self) -> Result<UrlSchemeConsent, PlatformError> {
        let bytes = match read_private_bounded(&self.path, MAX_PRIVATE_FILE_BYTES) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(UrlSchemeConsent::default());
            }
            Err(e) => {
                return Err(PlatformError::Backend(format!(
                    "reading URL scheme consent failed: {:?}",
                    e.kind()
                )));
            }
        };
        serde_json::from_slice(&bytes)
            .map_err(|_| PlatformError::Backend("URL scheme consent file is corrupt".into()))
    }

    /// Replaces the stored consent, creating the data directory if needed.
    pub fn save(&self, consent: &UrlSchemeConsent) -> Result<(), PlatformError> {
        let bytes = serde_json::to_vec_pretty(consent)
            .map_err(|_| PlatformError::Backend("encoding URL scheme consent failed".into()))?;
        write_private_atomic(&self.path, &bytes).map_err(|e| {
            PlatformError::Backend(format!("writing URL scheme consent failed: {:?}", e.kind()))
        })
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn memory_handler_records_registrations() -> Result<(), PlatformError> {
        let handler = MemoryDeepLinkHandler::new();
        let shared = handler.clone();
        assert!(handler.registrations().is_empty());
        handler.register_piluz_scheme()?;
        assert!(shared.is_registered(PILUZ_URL_SCHEME));
        assert!(!shared.is_registered(ZULIP_SSO_URL_SCHEME));
        shared.register_zulip_sso_scheme_opt_in()?;
        handler.register_piluz_scheme()?;
        assert_eq!(
            handler.registrations(),
            vec![PILUZ_URL_SCHEME, ZULIP_SSO_URL_SCHEME, PILUZ_URL_SCHEME]
        );
        let dynamic: &dyn DeepLinkHandler = &handler;
        dynamic.register_zulip_sso_scheme_opt_in()?;
        assert_eq!(shared.registrations().len(), 4);
        Ok(())
    }

    #[test]
    fn missing_file_loads_default_without_creating_it() -> TestResult {
        let dir = tempfile::tempdir()?;
        let store = UrlSchemeConsentStore::new(&dir.path().join("piluz"));
        assert_eq!(store.load()?, UrlSchemeConsent::default());
        assert!(!store.path().exists());
        assert!(!store.load()?.zulip_sso_opt_in);
        Ok(())
    }

    #[test]
    fn consent_round_trips_with_private_permissions() -> TestResult {
        let dir = tempfile::tempdir()?;
        let data_dir = dir.path().join("piluz");
        let store = UrlSchemeConsentStore::new(&data_dir);
        assert_eq!(store.path(), data_dir.join(URL_SCHEME_CONSENT_FILE));

        let consent = UrlSchemeConsent {
            zulip_sso_opt_in: true,
            restore_token: Some("restore-me-7f3a".into()),
        };
        store.save(&consent)?;
        assert_eq!(store.load()?, consent);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(store.path())?.permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        let revoked = UrlSchemeConsent::default();
        store.save(&revoked)?;
        assert_eq!(store.load()?, revoked);
        // Only the consent file remains; temporary files are renamed or removed.
        assert_eq!(fs::read_dir(&data_dir)?.count(), 1);
        Ok(())
    }

    #[test]
    fn corrupt_file_is_an_error_and_unknown_fields_are_ignored() -> TestResult {
        let dir = tempfile::tempdir()?;
        let store = UrlSchemeConsentStore::new(dir.path());
        fs::write(store.path(), b"{nope")?;
        let err = store.load().err().ok_or("expected an error")?;
        assert_eq!(
            err.to_string(),
            "platform backend failed: URL scheme consent file is corrupt"
        );

        fs::write(
            store.path(),
            br#"{"zulip_sso_opt_in": true, "added_later": 1}"#,
        )?;
        let loaded = store.load()?;
        assert!(loaded.zulip_sso_opt_in);
        assert_eq!(loaded.restore_token, None);
        Ok(())
    }

    #[test]
    fn oversized_file_is_an_error() -> TestResult {
        let dir = tempfile::tempdir()?;
        let store = UrlSchemeConsentStore::new(dir.path());
        let mut big = br#"{"zulip_sso_opt_in": true, "pad": ""#.to_vec();
        big.resize(MAX_PRIVATE_FILE_BYTES as usize + 1, b'x');
        fs::write(store.path(), big)?;
        let err = store.load().err().ok_or("expected an error")?;
        assert!(err.to_string().contains("InvalidData"), "{err}");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_file_is_refused() -> TestResult {
        let dir = tempfile::tempdir()?;
        let elsewhere = dir.path().join("elsewhere.json");
        fs::write(&elsewhere, br#"{"zulip_sso_opt_in": true}"#)?;
        let data_dir = dir.path().join("piluz");
        fs::create_dir_all(&data_dir)?;
        let store = UrlSchemeConsentStore::new(&data_dir);
        std::os::unix::fs::symlink(&elsewhere, store.path())?;
        let err = store.load().err().ok_or("expected an error")?;
        assert!(
            err.to_string()
                .contains("reading URL scheme consent failed"),
            "{err}"
        );
        Ok(())
    }

    #[test]
    fn debug_hides_restore_token_and_path() {
        let consent = UrlSchemeConsent {
            zulip_sso_opt_in: true,
            restore_token: Some("restore-me-7f3a".into()),
        };
        let shown = format!("{consent:?}");
        assert!(!shown.contains("restore-me"), "{shown}");
        assert!(shown.contains(REDACTED), "{shown}");

        let store = UrlSchemeConsentStore::new(Path::new("/home/someone/.local/share/piluz"));
        let shown = format!("{store:?}");
        assert!(!shown.contains("someone"), "{shown}");
    }

    #[test]
    fn scheme_names() {
        assert_eq!(PILUZ_URL_SCHEME, "piluz");
        assert_eq!(ZULIP_SSO_URL_SCHEME, "zulip");
    }
}
