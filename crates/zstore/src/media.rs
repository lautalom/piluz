//! Per-Account LRU disk cache for downloaded uploads, avatars, and emoji.

use std::fmt;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use zmodel::AccountId;

use crate::{StoreError, validate_account_id};

/// Default per-Account cache budget: 256 MiB.
pub const DEFAULT_MEDIA_CAPACITY_BYTES: u64 = 256 * 1024 * 1024;

/// Files under `<data_dir>/media/<account_id>/`, named by a hash of their source URL and
/// evicted least-recently-used first. `Debug` and errors never include URLs.
pub struct MediaCache {
    root: PathBuf,
    capacity_bytes: u64,
}

impl fmt::Debug for MediaCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MediaCache")
            .field("capacity_bytes", &self.capacity_bytes)
            .finish_non_exhaustive()
    }
}

/// FNV-1a, 64-bit: stable across Rust versions, unlike `DefaultHasher`.
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

impl MediaCache {
    pub fn open(data_dir: &Path, account: &AccountId) -> Result<Self, StoreError> {
        Self::with_capacity(data_dir, account, DEFAULT_MEDIA_CAPACITY_BYTES)
    }

    pub fn with_capacity(
        data_dir: &Path,
        account: &AccountId,
        capacity_bytes: u64,
    ) -> Result<Self, StoreError> {
        let root = data_dir.join("media").join(validate_account_id(account)?);
        fs::create_dir_all(&root)?;
        Ok(Self {
            root,
            capacity_bytes,
        })
    }

    pub fn capacity_bytes(&self) -> u64 {
        self.capacity_bytes
    }

    fn path_for(&self, url: &str) -> PathBuf {
        self.root
            .join(format!("{:016x}.bin", fnv1a(url.as_bytes())))
    }

    /// Cached bytes for `url`, marking the entry as recently used.
    pub fn get(&self, url: &str) -> Result<Option<Vec<u8>>, StoreError> {
        let path = self.path_for(url);
        match fs::read(&path) {
            Ok(bytes) => {
                if let Ok(file) = fs::File::options().append(true).open(&path) {
                    let _ = file.set_modified(SystemTime::now());
                }
                Ok(Some(bytes))
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Stores `bytes` for `url`, then evicts old entries past the budget.
    pub fn put(&self, url: &str, bytes: &[u8]) -> Result<(), StoreError> {
        let path = self.path_for(url);
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, bytes)?;
        fs::rename(&tmp, &path)?;
        self.evict()
    }

    /// Total bytes currently cached.
    pub fn size_bytes(&self) -> Result<u64, StoreError> {
        Ok(self.entries()?.iter().map(|(_, len, _)| len).sum())
    }

    fn entries(&self) -> Result<Vec<(PathBuf, u64, SystemTime)>, StoreError> {
        let mut out = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let meta = entry.metadata()?;
            if meta.is_file() {
                out.push((
                    entry.path(),
                    meta.len(),
                    meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                ));
            }
        }
        Ok(out)
    }

    /// Removes least-recently-used files until the cache fits its budget.
    pub fn evict(&self) -> Result<(), StoreError> {
        let mut entries = self.entries()?;
        let mut total: u64 = entries.iter().map(|(_, len, _)| len).sum();
        if total <= self.capacity_bytes {
            return Ok(());
        }
        entries.sort_by_key(|(_, _, modified)| *modified);
        for (path, len, _) in entries {
            if total <= self.capacity_bytes {
                break;
            }
            fs::remove_file(&path)?;
            total = total.saturating_sub(len);
        }
        tracing::debug!(total_bytes = total, "media cache evicted");
        Ok(())
    }

    /// Deletes the whole cache directory, for Account removal.
    pub fn remove_all(self) -> Result<(), StoreError> {
        match fs::remove_dir_all(&self.root) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caches_and_evicts_to_budget() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let cache = MediaCache::with_capacity(dir.path(), &AccountId("a1".to_owned()), 10)?;
        assert_eq!(cache.get("/user_uploads/1/a.png")?, None);
        cache.put("/user_uploads/1/a.png", b"123456")?;
        assert_eq!(
            cache.get("/user_uploads/1/a.png")?.as_deref(),
            Some(&b"123456"[..])
        );
        cache.put("/user_uploads/1/b.png", b"789012")?;
        assert!(cache.size_bytes()? <= 10);
        assert!(!format!("{cache:?}").contains("user_uploads"));
        cache.remove_all()?;
        Ok(())
    }

    fn set_mtime(cache: &MediaCache, url: &str, secs: u64) -> Result<(), StoreError> {
        let file = fs::File::options().append(true).open(cache.path_for(url))?;
        file.set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(secs))?;
        Ok(())
    }

    #[test]
    fn media_cache_lru_eviction_and_account_removal() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let a1 = AccountId("a1".to_owned());
        let cache = MediaCache::with_capacity(dir.path(), &a1, 12)?;
        cache.put("/a", b"aaaaaa")?;
        cache.put("/b", b"bbbbbb")?;
        // /a is older than /b on disk, then a read makes /a the most recently used.
        set_mtime(&cache, "/a", 100)?;
        set_mtime(&cache, "/b", 200)?;
        assert!(cache.get("/a")?.is_some());
        cache.put("/c", b"cccccc")?;
        assert!(
            cache.get("/b")?.is_none(),
            "least recently used entry evicted"
        );
        assert!(cache.get("/a")?.is_some());
        assert!(cache.get("/c")?.is_some());
        assert!(cache.size_bytes()? <= 12);

        let other = MediaCache::with_capacity(dir.path(), &AccountId("a2".to_owned()), 12)?;
        other.put("/a", b"keep")?;
        cache.remove_all()?;
        assert!(!dir.path().join("media").join("a1").exists());
        assert!(dir.path().join("media").join("a2").exists());
        assert_eq!(other.get("/a")?.as_deref(), Some(&b"keep"[..]));
        Ok(())
    }
}
