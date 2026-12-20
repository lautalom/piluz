//! [`SecretStore`] backed by Rune's credential store (macOS Keychain, Windows Credential
//! Manager, Linux Secret Service).

use std::fmt;

use rune_shell::credentials::{CredentialError, Credentials};

use crate::{PlatformError, SecretStore};

/// Service name every Zune secret is stored under. Each Account gets its own entry, keyed by
/// its account id.
pub const SECRET_SERVICE_NAME: &str = "io.zune.client";

/// [`SecretStore`] over [`rune_shell::credentials::Credentials`].
///
/// Calls block on the OS keychain, so callers must run them off the UI thread.
pub struct RuneSecretStore {
    credentials: Credentials,
}

impl RuneSecretStore {
    /// The platform's credential store. Rune substitutes a process-wide in-memory store when
    /// `RUNE_CREDENTIALS=memory` is set or the process runs headless.
    pub fn system() -> Self {
        Self {
            credentials: Credentials::system(),
        }
    }

    /// A private in-memory store for deterministic tests.
    pub fn in_memory() -> Self {
        Self {
            credentials: Credentials::memory(),
        }
    }
}

impl fmt::Debug for RuneSecretStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RuneSecretStore")
            .field("persistent", &self.credentials.is_persistent())
            .finish_non_exhaustive()
    }
}

/// Maps a Rune error to a [`PlatformError`] with a fixed message. `CredentialError::Failed`
/// text is dropped because it may echo the service or account name.
fn map_error(err: CredentialError) -> PlatformError {
    match err {
        CredentialError::Unsupported => PlatformError::Unavailable("credential store unavailable"),
        CredentialError::Denied => PlatformError::Backend("credential store access denied".into()),
        CredentialError::Empty | CredentialError::Invalid => {
            PlatformError::Backend("credential store rejected the account id or secret".into())
        }
        CredentialError::Failed(_) => PlatformError::Backend("credential store failed".into()),
    }
}

impl SecretStore for RuneSecretStore {
    fn get(&self, account_id: &str) -> Result<Option<String>, PlatformError> {
        let found = self
            .credentials
            .read_account(SECRET_SERVICE_NAME, account_id)
            .map_err(map_error)?;
        let Some(credential) = found else {
            return Ok(None);
        };
        match std::str::from_utf8(credential.secret()) {
            Ok(secret) => Ok(Some(secret.to_owned())),
            Err(_) => Err(PlatformError::Backend(
                "stored secret is not valid UTF-8".into(),
            )),
        }
    }

    fn set(&self, account_id: &str, secret: &str) -> Result<(), PlatformError> {
        self.credentials
            .write_account(SECRET_SERVICE_NAME, account_id, secret.as_bytes())
            .map_err(map_error)
    }

    fn delete(&self, account_id: &str) -> Result<(), PlatformError> {
        self.credentials
            .delete_account(SECRET_SERVICE_NAME, account_id)
            .map(|_| ())
            .map_err(map_error)
    }
}

/// The secret store the app uses: the OS keychain via Rune.
pub fn default_secret_store() -> Box<dyn SecretStore> {
    Box::new(RuneSecretStore::system())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_missing_is_none() -> Result<(), PlatformError> {
        let store = RuneSecretStore::in_memory();
        assert_eq!(store.get("acct")?, None);
        Ok(())
    }

    #[test]
    fn set_then_get_and_overwrite() -> Result<(), PlatformError> {
        let store = RuneSecretStore::in_memory();
        store.set("acct", "k1")?;
        assert_eq!(store.get("acct")?.as_deref(), Some("k1"));
        store.set("acct", "k2")?;
        assert_eq!(store.get("acct")?.as_deref(), Some("k2"));
        Ok(())
    }

    #[test]
    fn delete_existing_and_missing() -> Result<(), PlatformError> {
        let store = RuneSecretStore::in_memory();
        store.set("acct", "k1")?;
        store.delete("acct")?;
        assert_eq!(store.get("acct")?, None);
        store.delete("acct")?;
        store.delete("never-existed")?;
        Ok(())
    }

    #[test]
    fn accounts_are_isolated() -> Result<(), PlatformError> {
        let store = RuneSecretStore::in_memory();
        store.set("a", "ka")?;
        store.set("b", "kb")?;
        store.delete("a")?;
        assert_eq!(store.get("a")?, None);
        assert_eq!(store.get("b")?.as_deref(), Some("kb"));
        store.set("a", "ka2")?;
        assert_eq!(store.get("b")?.as_deref(), Some("kb"));
        Ok(())
    }

    #[test]
    fn invalid_utf8_is_backend_error_without_bytes() -> Result<(), CredentialError> {
        let store = RuneSecretStore::in_memory();
        store
            .credentials
            .write_account(SECRET_SERVICE_NAME, "acct", &[0xff, 0xfe, b'x'])?;
        let err = store.get("acct").err();
        let Some(PlatformError::Backend(msg)) = &err else {
            panic!("expected Backend error, got {err:?}");
        };
        assert!(msg.contains("UTF-8"));
        assert!(!format!("{err:?}").contains("acct"));
        Ok(())
    }

    #[test]
    fn debug_output_is_redacted_and_non_empty() -> Result<(), PlatformError> {
        let store = RuneSecretStore::in_memory();
        store.set("acct-id-42", "very-secret-key")?;
        let shown = format!("{store:?}");
        assert!(shown.contains("RuneSecretStore"));
        assert!(!shown.contains("very-secret-key"));
        assert!(!shown.contains("acct-id-42"));
        Ok(())
    }

    #[test]
    fn errors_do_not_leak_account_or_secret() {
        let store = RuneSecretStore::in_memory();
        // An empty account id is rejected by Rune.
        let err = store.set("", "very-secret-key").err();
        assert!(matches!(err, Some(PlatformError::Backend(_))));
        let shown = format!("{err:?}");
        assert!(!shown.contains("very-secret-key"));

        let leaky = map_error(CredentialError::Failed(
            "acct-id-42 at io.zune.client".into(),
        ));
        assert!(!format!("{leaky:?} {leaky}").contains("acct-id-42"));
        assert!(matches!(
            map_error(CredentialError::Unsupported),
            PlatformError::Unavailable("credential store unavailable")
        ));
        assert!(matches!(
            map_error(CredentialError::Denied),
            PlatformError::Backend(m) if m == "credential store access denied"
        ));
    }

    /// Removes the live-test entry even when an assertion fails.
    struct Cleanup {
        store: RuneSecretStore,
        account: String,
    }

    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = self.store.delete(&self.account);
        }
    }

    /// Needs a running Secret Service (GNOME Keyring or KWallet) on Linux, the Keychain on
    /// macOS, or Credential Manager on Windows. Run with `-- --ignored` and without
    /// `RUNE_CREDENTIALS=memory`.
    #[test]
    #[ignore]
    fn live_os_keychain_round_trip() -> Result<(), PlatformError> {
        let guard = Cleanup {
            store: RuneSecretStore::system(),
            account: format!("zune-live-test-{}", std::process::id()),
        };
        let store = &guard.store;
        let account = guard.account.as_str();
        assert!(
            store.credentials.is_persistent(),
            "Credentials::system() fell back to the in-memory store; unset RUNE_CREDENTIALS"
        );
        assert_eq!(store.get(account)?, None);
        store.set(account, "live-secret-1")?;
        assert_eq!(store.get(account)?.as_deref(), Some("live-secret-1"));
        store.set(account, "live-secret-2")?;
        assert_eq!(store.get(account)?.as_deref(), Some("live-secret-2"));
        store.delete(account)?;
        assert_eq!(store.get(account)?, None);
        Ok(())
    }
}
