//! The non-secret Account list, `<data_dir>/accounts.json`.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zmodel::{AccountId, UserId};

use crate::{StoreError, validate_account_id};

/// One Account as recorded on disk. Holds no API key, password, or email address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountIndexEntry {
    pub account_id: AccountId,
    /// Canonical Organization URL.
    pub realm_url: String,
    pub display_name: String,
    pub user_id: UserId,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct IndexFile {
    version: u32,
    accounts: Vec<AccountIndexEntry>,
}

/// Reads and writes `accounts.json`.
#[derive(Debug)]
pub struct AccountIndex {
    path: PathBuf,
    entries: Vec<AccountIndexEntry>,
}

impl AccountIndex {
    pub const FILE_NAME: &'static str = "accounts.json";

    /// Loads the index from `data_dir`; a missing file is an empty index.
    pub fn load(data_dir: &Path) -> Result<Self, StoreError> {
        let path = data_dir.join(Self::FILE_NAME);
        let entries = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice::<IndexFile>(&bytes)?.accounts,
            Err(e) if e.kind() == ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
        };
        Ok(Self { path, entries })
    }

    pub fn entries(&self) -> &[AccountIndexEntry] {
        &self.entries
    }

    /// Adds or replaces the entry with the same `account_id`.
    pub fn upsert(&mut self, entry: AccountIndexEntry) -> Result<(), StoreError> {
        validate_account_id(&entry.account_id)?;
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

    /// Writes the index atomically (temporary file, then rename).
    pub fn save(&self) -> Result<(), StoreError> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let file = IndexFile {
            version: 1,
            accounts: self.entries.clone(),
        };
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(&file)?)?;
        fs::rename(&tmp, &self.path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
                })
                .is_err()
        );
        Ok(())
    }
}
