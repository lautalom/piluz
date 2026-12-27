//! The non-secret Account list, `<data_dir>/accounts.json`.

use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zmodel::{AccountId, UserId};

use crate::{StoreError, private, validate_account_id};

/// One Account as recorded on disk. Holds no API key, password, or email address. `Debug` says
/// whether there is a `realm_icon_url` and leaves out the URL.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountIndexEntry {
    pub account_id: AccountId,
    /// Canonical Organization URL.
    pub realm_url: String,
    pub display_name: String,
    pub user_id: UserId,
    /// The Organization's logo as in [`zmodel::AccountState::realm_icon_url`], to show before the
    /// first connection. Left out of the file while there is none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub realm_icon_url: Option<String>,
}

impl fmt::Debug for AccountIndexEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccountIndexEntry")
            .field("account_id", &self.account_id)
            .field("realm_url", &self.realm_url)
            .field("display_name", &self.display_name)
            .field("user_id", &self.user_id)
            .field("has_realm_icon", &self.realm_icon_url.is_some())
            .finish()
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct IndexFile {
    version: u32,
    accounts: Vec<AccountIndexEntry>,
    /// Left out while empty, so version 1 files from before it was added stay as they are.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pending_removals: Vec<AccountId>,
}

/// Reads and writes `accounts.json`.
#[derive(Debug)]
pub struct AccountIndex {
    path: PathBuf,
    entries: Vec<AccountIndexEntry>,
    pending_removals: Vec<AccountId>,
}

impl AccountIndex {
    pub const FILE_NAME: &'static str = private::ACCOUNTS_FILE;

    /// Loads the index from `data_dir`; a missing file is an empty index. On Unix, makes an
    /// existing index file owner-only, and `data_dir` too if Piluz has stored data there.
    pub fn load(data_dir: &Path) -> Result<Self, StoreError> {
        let (path, file): (_, IndexFile) =
            private::read_json_or_default(data_dir, Self::FILE_NAME)?;
        Ok(Self {
            path,
            entries: file.accounts,
            pending_removals: file.pending_removals,
        })
    }

    pub fn entries(&self) -> &[AccountIndexEntry] {
        &self.entries
    }

    /// The entry for `user_id` at the Organization with this canonical URL. The stored
    /// `account_id` names the Account's files, so use it instead of deriving a new one.
    pub fn find_by_realm_user(
        &self,
        realm_url: &str,
        user_id: UserId,
    ) -> Option<&AccountIndexEntry> {
        self.entries
            .iter()
            .find(|e| e.user_id == user_id && e.realm_url == realm_url)
    }

    /// [`upsert`](Self::upsert), but fails with [`StoreError::AccountIdCollision`] and changes
    /// nothing when the `account_id` is taken by another `realm_url` or `user_id`. A server
    /// picks its users' IDs, so it can try to produce the ID of someone else's Account.
    pub fn upsert_checked(&mut self, entry: AccountIndexEntry) -> Result<(), StoreError> {
        let taken = self.entries.iter().any(|e| {
            e.account_id == entry.account_id
                && (e.realm_url != entry.realm_url || e.user_id != entry.user_id)
        });
        if taken {
            return Err(StoreError::AccountIdCollision);
        }
        self.upsert(entry)
    }

    /// Adds or replaces the entry with the same `account_id`. The Account is no longer waiting to
    /// be removed.
    pub fn upsert(&mut self, entry: AccountIndexEntry) -> Result<(), StoreError> {
        validate_account_id(&entry.account_id)?;
        self.clear_pending_removal(&entry.account_id);
        match self
            .entries
            .iter_mut()
            .find(|e| e.account_id == entry.account_id)
        {
            Some(existing) => *existing = entry,
            None => self.entries.push(entry),
        }
        Ok(())
    }

    pub fn remove(&mut self, id: &AccountId) -> Option<AccountIndexEntry> {
        let pos = self.entries.iter().position(|e| &e.account_id == id)?;
        Some(self.entries.remove(pos))
    }

    /// Removed Accounts whose database, images, or API key may still be there.
    pub fn pending_removals(&self) -> &[AccountId] {
        &self.pending_removals
    }

    /// Takes the Account out of [`entries`](Self::entries) and keeps its ID in
    /// [`pending_removals`](Self::pending_removals) until
    /// [`clear_pending_removal`](Self::clear_pending_removal).
    pub fn mark_pending_removal(&mut self, id: AccountId) -> Result<(), StoreError> {
        validate_account_id(&id)?;
        self.remove(&id);
        if !self.pending_removals.contains(&id) {
            self.pending_removals.push(id);
        }
        Ok(())
    }

    /// Forgets a removal that is complete. Returns whether `id` was waiting for one.
    pub fn clear_pending_removal(&mut self, id: &AccountId) -> bool {
        let before = self.pending_removals.len();
        self.pending_removals.retain(|pending| pending != id);
        self.pending_removals.len() != before
    }

    /// Writes the index atomically (temporary file, sync, then rename), owner-only on Unix.
    pub fn save(&self) -> Result<(), StoreError> {
        let file = IndexFile {
            version: 1,
            accounts: self.entries.clone(),
            pending_removals: self.pending_removals.clone(),
        };
        if let Some(data_dir) = self.path.parent() {
            private::write_json_atomic(data_dir, &self.path, &file)
        } else {
            private::write_atomic(&self.path, &serde_json::to_vec_pretty(&file)?)?;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn index_round_trips() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let mut index = AccountIndex::load(dir.path())?;
        assert!(index.entries().is_empty());
        index.upsert(AccountIndexEntry {
            account_id: AccountId("a1".to_owned()),
            realm_url: "https://chat.zune.test/".to_owned(),
            display_name: "Owner One".to_owned(),
            user_id: UserId(8),
            realm_icon_url: None,
        })?;
        index.save()?;
        let loaded = AccountIndex::load(dir.path())?;
        assert_eq!(loaded.entries(), index.entries());
        assert!(
            index
                .upsert(AccountIndexEntry {
                    account_id: AccountId("../x".to_owned()),
                    realm_url: String::new(),
                    display_name: String::new(),
                    user_id: UserId(1),
                    realm_icon_url: None,
                })
                .is_err()
        );
        Ok(())
    }

    fn entry(id: &str, realm_url: &str, user_id: u64, display_name: &str) -> AccountIndexEntry {
        AccountIndexEntry {
            account_id: AccountId(id.to_owned()),
            realm_url: realm_url.to_owned(),
            display_name: display_name.to_owned(),
            user_id: UserId(user_id),
            realm_icon_url: None,
        }
    }

    #[test]
    fn upsert_checked_refuses_an_id_owned_by_another_account() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let mut index = AccountIndex::load(dir.path())?;
        // Both derive this ID with 64-bit FNV-1a.
        let id = "acct-fba510c160b81e4b";
        let first = entry(id, "https://chat.example.com/", 7, "Owner");
        index.upsert_checked(first.clone())?;
        for other in [
            entry(id, "https://z0.evil.test/", 1_974_008_762_615_337_117, "E"),
            entry(id, "https://z0.evil.test/", 7, "E"),
            entry(id, "https://chat.example.com/", 8, "E"),
        ] {
            assert!(matches!(
                index.upsert_checked(other),
                Err(StoreError::AccountIdCollision)
            ));
            assert_eq!(index.entries(), std::slice::from_ref(&first));
        }
        assert!(matches!(
            index.upsert_checked(entry("../x", "https://a.test/", 1, "X")),
            Err(StoreError::InvalidAccountId)
        ));
        Ok(())
    }

    #[test]
    fn upsert_checked_updates_the_same_account() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let mut index = AccountIndex::load(dir.path())?;
        index.upsert_checked(entry("a1", "https://a.test/", 7, "Old name"))?;
        index.upsert_checked(entry("a2", "https://a.test/", 8, "Other user"))?;
        index.upsert_checked(entry("a1", "https://a.test/", 7, "New name"))?;
        assert_eq!(index.entries().len(), 2);

        let found = |realm: &str, user: u64| {
            index
                .find_by_realm_user(realm, UserId(user))
                .map(|e| (e.account_id.as_str(), e.display_name.as_str()))
        };
        assert_eq!(found("https://a.test/", 7), Some(("a1", "New name")));
        assert_eq!(found("https://a.test/", 8), Some(("a2", "Other user")));
        assert_eq!(found("https://a.test/", 9), None);
        assert_eq!(found("https://b.test/", 7), None);
        Ok(())
    }

    #[test]
    fn pending_removals_round_trip_until_cleared() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let id = |s: &str| AccountId(s.to_owned());
        let mut index = AccountIndex::load(dir.path())?;
        for name in ["a1", "a2", "a3"] {
            index.upsert(entry(name, "https://a.test/", 7, "Owner"))?;
        }
        index.mark_pending_removal(id("a1"))?;
        index.mark_pending_removal(id("a2"))?;
        // Marking twice, or an Account that is not in the list, keeps one entry each.
        index.mark_pending_removal(id("a1"))?;
        index.mark_pending_removal(id("gone"))?;
        assert!(matches!(
            index.mark_pending_removal(id("../a3")),
            Err(StoreError::InvalidAccountId)
        ));
        index.save()?;

        let mut index = AccountIndex::load(dir.path())?;
        assert_eq!(index.pending_removals(), [id("a1"), id("a2"), id("gone")]);
        assert_eq!(index.entries().len(), 1);
        assert_eq!(index.entries()[0].account_id, id("a3"));
        assert!(index.clear_pending_removal(&id("a2")));
        assert!(!index.clear_pending_removal(&id("a2")));

        // Signing in again calls the removal off, and a refused sign-in does not.
        index.mark_pending_removal(id("a3"))?;
        assert!(
            index
                .upsert(entry("../a1", "https://a.test/", 7, ""))
                .is_err()
        );
        assert_eq!(index.pending_removals().len(), 3);
        index.upsert_checked(entry("a1", "https://b.test/", 8, "Back"))?;
        index.upsert(entry("gone", "https://a.test/", 9, "Back"))?;
        assert_eq!(index.pending_removals(), [id("a3")]);
        assert_eq!(index.entries().len(), 2);
        index.save()?;
        let index = AccountIndex::load(dir.path())?;
        assert_eq!(index.pending_removals(), [id("a3")]);
        Ok(())
    }

    #[test]
    fn a_file_without_pending_removals_loads_and_stays_the_same() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join(AccountIndex::FILE_NAME);
        let old = r#"{
  "version": 1,
  "accounts": [
    {
      "account_id": "a1",
      "realm_url": "https://a.test/",
      "display_name": "Owner",
      "user_id": 7
    }
  ]
}"#;
        fs::write(&file, old)?;
        let index = AccountIndex::load(dir.path())?;
        assert_eq!(
            index.entries(),
            [entry("a1", "https://a.test/", 7, "Owner")]
        );
        assert!(index.pending_removals().is_empty());
        index.save()?;
        assert_eq!(fs::read_to_string(&file)?, old);
        Ok(())
    }

    #[test]
    fn an_organization_icon_round_trips_and_stays_out_of_debug() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let with_icon = AccountIndexEntry {
            realm_icon_url: Some("/user_avatars/2/realm/icon.png?version=3".to_owned()),
            ..entry("a1", "https://a.test/", 7, "Owner")
        };
        let mut index = AccountIndex::load(dir.path())?;
        index.upsert(with_icon.clone())?;
        index.save()?;
        let loaded = AccountIndex::load(dir.path())?;
        assert_eq!(loaded.entries(), std::slice::from_ref(&with_icon));
        let debug = format!("{loaded:?}");
        assert!(debug.contains("has_realm_icon: true"), "{debug}");
        assert!(!debug.contains("icon.png"), "{debug}");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn index_and_data_dir_are_owner_only() -> Result<(), StoreError> {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| -> std::io::Result<u32> {
            Ok(fs::metadata(path)?.permissions().mode() & 0o777)
        };
        let dir = tempfile::tempdir()?;
        let data_dir = dir.path().join("piluz");
        let file = data_dir.join(AccountIndex::FILE_NAME);
        AccountIndex::load(&data_dir)?.save()?;
        assert_eq!((mode(&data_dir)?, mode(&file)?), (0o700, 0o600));

        // Files from an older version are tightened by a load, and by a save.
        for save in [false, true] {
            let index = AccountIndex::load(&data_dir)?;
            fs::set_permissions(&data_dir, fs::Permissions::from_mode(0o755))?;
            fs::set_permissions(&file, fs::Permissions::from_mode(0o644))?;
            if save {
                index.save()?;
            } else {
                AccountIndex::load(&data_dir)?;
            }
            assert_eq!((mode(&data_dir)?, mode(&file)?), (0o700, 0o600));
        }
        assert_eq!(fs::read_dir(&data_dir)?.count(), 1);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn an_unrelated_directory_keeps_its_mode() -> Result<(), StoreError> {
        use std::os::unix::fs::PermissionsExt;
        for mode in [0o755, 0o770] {
            let dir = tempfile::tempdir()?;
            fs::set_permissions(dir.path(), fs::Permissions::from_mode(mode))?;
            let index = AccountIndex::load(dir.path())?;
            let current = || -> std::io::Result<u32> {
                Ok(fs::metadata(dir.path())?.permissions().mode() & 0o777)
            };
            assert_eq!(current()?, mode);
            // The file itself is private even while the directory is not.
            index.save()?;
            assert_eq!(current()?, mode);
            let file = fs::metadata(dir.path().join(AccountIndex::FILE_NAME))?;
            assert_eq!(file.permissions().mode() & 0o777, 0o600);
        }
        Ok(())
    }

    #[test]
    fn load_returns_json_error_on_corrupt_index() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        fs::write(dir.path().join(AccountIndex::FILE_NAME), "{not json")?;
        assert!(matches!(
            AccountIndex::load(dir.path()),
            Err(StoreError::Json(_))
        ));
        Ok(())
    }
}
