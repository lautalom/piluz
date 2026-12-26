//! [`SecretStore`] backed by Rune's credential store (macOS Keychain, Windows Credential
//! Manager, Linux Secret Service).

use std::fmt;

use rune_shell::credentials::{CredentialError, Credentials};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::{PlatformError, SecretStore};

/// Service name every Piluz secret is stored under. Each Account gets its own entry, keyed by
/// its account id.
pub const SECRET_SERVICE_NAME: &str = "app.piluz.client";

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

/// Username and API key for one Account, stored as a single keychain secret.
///
/// Wire format: `v1\n<username>\n<api_key>`. The fields cannot contain `\n`, `\r`, or `\0`.
/// Both fields are zeroed on drop. That does not reach copies made by the caller or by a string
/// that was reallocated before it was stored here.
pub struct StoredCredentials {
    pub username: String,
    pub api_key: String,
}

impl fmt::Debug for StoredCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredCredentials")
            .field("username", &"[REDACTED]")
            .field("api_key", &"[REDACTED]")
            .finish()
    }
}

impl Zeroize for StoredCredentials {
    fn zeroize(&mut self) {
        self.username.zeroize();
        self.api_key.zeroize();
    }
}

impl Drop for StoredCredentials {
    fn drop(&mut self) {
        self.zeroize();
    }
}

impl ZeroizeOnDrop for StoredCredentials {}

const CREDENTIALS_VERSION: &str = "v1";

fn invalid_credentials(reason: &'static str) -> PlatformError {
    PlatformError::Backend(format!("invalid stored credentials: {reason}"))
}

impl StoredCredentials {
    /// Serializes to the keychain wire format. The caller must zero the result after use, as
    /// [`store_credentials`] does.
    pub fn encode(&self) -> Result<String, PlatformError> {
        for field in [&self.username, &self.api_key] {
            if field.is_empty() {
                return Err(invalid_credentials("empty field"));
            }
            if field.contains(['\n', '\r', '\0']) {
                return Err(invalid_credentials("forbidden control character"));
            }
        }
        // Sized up front: growing the string would leave unwiped copies of it on the heap.
        let parts = [
            CREDENTIALS_VERSION,
            "\n",
            &self.username,
            "\n",
            &self.api_key,
        ];
        let mut wire = String::with_capacity(parts.iter().map(|part| part.len()).sum());
        for part in parts {
            wire.push_str(part);
        }
        Ok(wire)
    }

    /// Parses the keychain wire format. Error messages never contain the input.
    pub fn decode(raw: &str) -> Result<Self, PlatformError> {
        let mut lines = raw.split('\n');
        let (Some(version), Some(username), Some(api_key), None) =
            (lines.next(), lines.next(), lines.next(), lines.next())
        else {
            return Err(invalid_credentials("wrong number of lines"));
        };
        if version != CREDENTIALS_VERSION {
            return Err(invalid_credentials("unsupported version"));
        }
        for field in [username, api_key] {
            if field.is_empty() {
                return Err(invalid_credentials("empty field"));
            }
            if field.contains(['\r', '\0']) {
                return Err(invalid_credentials("forbidden control character"));
            }
        }
        Ok(Self {
            username: username.to_owned(),
            api_key: api_key.to_owned(),
        })
    }
}

/// The wire format of `creds` in a buffer that is zeroed on drop.
fn encode_wiped(creds: &StoredCredentials) -> Result<Zeroizing<String>, PlatformError> {
    creds.encode().map(Zeroizing::new)
}

/// The raw secret stored under `account_id` in a buffer that is zeroed on drop.
fn read_wiped(
    store: &dyn SecretStore,
    account_id: &str,
) -> Result<Option<Zeroizing<String>>, PlatformError> {
    Ok(store.get(account_id)?.map(Zeroizing::new))
}

/// Encodes `creds` and stores them under `account_id`.
pub fn store_credentials(
    store: &dyn SecretStore,
    account_id: &str,
    creds: &StoredCredentials,
) -> Result<(), PlatformError> {
    store.set(account_id, &encode_wiped(creds)?)
}

/// Loads and decodes the credentials stored under `account_id`, if any.
pub fn load_credentials(
    store: &dyn SecretStore,
    account_id: &str,
) -> Result<Option<StoredCredentials>, PlatformError> {
    read_wiped(store, account_id)?
        .map(|raw| StoredCredentials::decode(&raw))
        .transpose()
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
            "acct-id-42 at app.piluz.client".into(),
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
            account: format!("piluz-live-test-{}", std::process::id()),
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

    mod credentials {
        use super::super::*;
        use crate::MemorySecretStore;

        fn creds(u: &str, k: &str) -> StoredCredentials {
            StoredCredentials {
                username: u.into(),
                api_key: k.into(),
            }
        }

        #[test]
        fn round_trips_through_memory_store() -> Result<(), PlatformError> {
            let store = MemorySecretStore::new();
            store_credentials(&store, "acct", &creds("alice@example.org", "k3y"))?;
            let loaded = load_credentials(&store, "acct")?;
            let loaded = loaded.ok_or(PlatformError::Poisoned)?;
            assert_eq!(loaded.username, "alice@example.org");
            assert_eq!(loaded.api_key, "k3y");
            Ok(())
        }

        #[test]
        fn missing_account_is_none() -> Result<(), PlatformError> {
            let store = MemorySecretStore::new();
            assert!(load_credentials(&store, "nope")?.is_none());
            Ok(())
        }

        #[test]
        fn encode_rejects_bad_fields_without_leaking() {
            let cases = [
                creds("", "SECRETKEY"),
                creds("SECRETUSER", ""),
                creds("SECRET\nUSER", "SECRETKEY"),
                creds("SECRETUSER", "SECRET\rKEY"),
                creds("SECRETUSER", "SECRET\0KEY"),
            ];
            for c in &cases {
                let err = c.encode().err();
                assert!(err.is_some());
                let shown = format!("{err:?}");
                assert!(!shown.contains("SECRET"), "{shown}");
            }
        }

        #[test]
        fn decode_rejects_malformed_without_leaking() {
            let cases = [
                "v2\nSECRETUSER\nSECRETKEY",
                "v1\nSECRETUSER",
                "v1\nSECRETUSER\nSECRETKEY\nSECRETEXTRA",
                "v1\nSECRETUSER\nSECRETKEY\n",
                "v1\n\nSECRETKEY",
                "v1\nSECRETUSER\n",
                "v1\nSECRET\rUSER\nSECRETKEY",
                "v1\nSECRETUSER\nSECRET\0KEY",
                "SECRETUSER",
                "",
            ];
            for raw in cases {
                let err = StoredCredentials::decode(raw).err();
                assert!(err.is_some(), "accepted {raw:?}");
                let shown = format!(
                    "{err:?} {}",
                    err.as_ref().map(|e| e.to_string()).unwrap_or_default()
                );
                assert!(!shown.contains("SECRET"), "{shown}");
            }
        }

        /// Reading freed memory needs `unsafe`, which the workspace forbids, so the wipe on drop
        /// is checked through the types: each buffer holding the key must be `ZeroizeOnDrop`.
        #[test]
        fn key_buffers_are_zeroized() -> Result<(), PlatformError> {
            fn assert_wiped_on_drop<T: ZeroizeOnDrop>(_: &T) {}

            let mut c = creds("alice@example.org", "k3y");
            assert_wiped_on_drop(&c);
            let encoded = encode_wiped(&c)?;
            assert_wiped_on_drop(&encoded);
            assert_eq!(encoded.as_str(), "v1\nalice@example.org\nk3y");
            // Exactly sized, so encoding never reallocated and left a copy behind.
            assert_eq!(encoded.capacity(), encoded.len());

            let store = MemorySecretStore::new();
            store_credentials(&store, "acct", &c)?;
            let raw = read_wiped(&store, "acct")?.ok_or(PlatformError::Poisoned)?;
            assert_wiped_on_drop(&raw);
            assert_eq!(raw.as_str(), encoded.as_str());

            c.zeroize();
            assert!(c.username.is_empty() && c.api_key.is_empty());
            Ok(())
        }

        #[test]
        fn debug_omits_values() {
            let shown = format!("{:?}", creds("alice-user", "very-secret-key"));
            assert!(!shown.contains("alice-user"));
            assert!(!shown.contains("very-secret-key"));
            assert!(shown.contains("[REDACTED]"));
        }
    }
}
