//! Per-Account LRU disk cache for downloaded uploads, avatars, and emoji.

use std::fmt;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use zmodel::AccountId;

use crate::{StoreError, private, sha256_hex, validate_account_id};

/// Default per-Account cache budget: 256 MiB.
pub const DEFAULT_MEDIA_CAPACITY_BYTES: u64 = 256 * 1024 * 1024;
/// Cache hits skip updating mtime when it is already fresher than this.
const MTIME_REFRESH_INTERVAL: Duration = Duration::from_secs(3600);

/// Files under `<data_dir>/media/<account_id>/`, named by the SHA-256 of their source URL and
/// evicted least-recently-used first. `Debug` and errors never include URLs.
///
/// Files that older versions named by a 64-bit hash are never read again. They count towards the
/// budget until they are evicted.
#[derive(Clone)]
pub struct MediaCache {
    root: PathBuf,
    capacity_bytes: u64,
    total_bytes: Arc<Mutex<Option<u64>>>,
}

impl fmt::Debug for MediaCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MediaCache")
            .field("capacity_bytes", &self.capacity_bytes)
            .finish_non_exhaustive()
    }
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
        let media_dir = data_dir.join(private::MEDIA_DIR);
        let root = media_dir.join(validate_account_id(account)?);
        private::restrict_data_dir(data_dir);
        private::create_dir_all(&root)?;
        private::restrict(&media_dir);
        private::restrict(&root);
        private::restrict_files_in(&root);
        Ok(Self {
            root,
            capacity_bytes,
            total_bytes: Arc::new(Mutex::new(None)),
        })
    }

    fn path_for(&self, url: &str) -> PathBuf {
        self.root
            .join(format!("{}.bin", sha256_hex(url.as_bytes())))
    }

    /// Cached bytes for `url`, marking the entry as recently used if its mtime is stale.
    pub fn get(&self, url: &str) -> Result<Option<Vec<u8>>, StoreError> {
        let path = self.path_for(url);
        match fs::read(&path) {
            Ok(bytes) => {
                let stale = fs::metadata(&path)
                    .and_then(|meta| meta.modified())
                    .is_ok_and(|modified| {
                        SystemTime::now()
                            .duration_since(modified)
                            .is_ok_and(|age| age >= MTIME_REFRESH_INTERVAL)
                    });
                if stale && let Ok(file) = fs::File::options().append(true).open(&path) {
                    let _ = file.set_modified(SystemTime::now());
                }
                Ok(Some(bytes))
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Stores `bytes` for `url`, evicting old entries only when the tracked total exceeds the budget.
    pub fn put(&self, url: &str, bytes: &[u8]) -> Result<(), StoreError> {
        let path = self.path_for(url);
        let mut guard = self
            .total_bytes
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let prev_len = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        private::write_atomic_no_sync(&path, bytes)?;
        let total = match *guard {
            Some(current) => current
                .saturating_sub(prev_len)
                .saturating_add(bytes.len() as u64),
            None => self.size_bytes()?,
        };
        *guard = Some(total);
        if total > self.capacity_bytes {
            self.evict_locked(&mut guard)?;
        }
        Ok(())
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
        let mut guard = self
            .total_bytes
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        self.evict_locked(&mut guard)
    }

    fn evict_locked(&self, tracked_total: &mut Option<u64>) -> Result<(), StoreError> {
        let mut entries = self.entries()?;
        let mut total: u64 = entries.iter().map(|(_, len, _)| len).sum();
        if total > self.capacity_bytes {
            entries.sort_by_key(|(_, _, modified)| *modified);
            for (path, len, _) in entries {
                if total <= self.capacity_bytes {
                    break;
                }
                fs::remove_file(&path)?;
                total = total.saturating_sub(len);
            }
            tracing::debug!(total_bytes = total, "media cache evicted");
        }
        *tracked_total = Some(total);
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

    #[test]
    fn files_are_named_by_the_sha256_of_the_url() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let cache = MediaCache::open(dir.path(), &AccountId("a1".to_owned()))?;
        cache.put("abc", b"x")?;
        let name = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad.bin";
        assert!(dir.path().join("media").join("a1").join(name).is_file());
        assert_eq!(cache.entries()?.len(), 1);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn cache_directories_and_files_are_owner_only() -> Result<(), StoreError> {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| -> std::io::Result<u32> {
            Ok(fs::metadata(path)?.permissions().mode() & 0o777)
        };
        let dir = tempfile::tempdir()?;
        let data_dir = dir.path().join("piluz");
        let account = AccountId("a1".to_owned());
        let media = data_dir.join("media");
        let dirs = [data_dir.clone(), media.clone(), media.join("a1")];

        let cache = MediaCache::open(&data_dir, &account)?;
        cache.put("/a", b"one")?;
        assert_eq!(mode(&cache.path_for("/a"))?, 0o600);
        for dir in &dirs {
            assert_eq!(mode(dir)?, 0o700);
            fs::set_permissions(dir, fs::Permissions::from_mode(0o755))?;
        }
        fs::set_permissions(cache.path_for("/a"), fs::Permissions::from_mode(0o644))?;

        // Opening again tightens what an older version left readable.
        MediaCache::open(&data_dir, &account)?;
        for dir in &dirs {
            assert_eq!(mode(dir)?, 0o700);
        }
        assert_eq!(mode(&cache.path_for("/a"))?, 0o600);

        // A directory that was there before Piluz keeps its mode. What Piluz adds is private.
        let shared = dir.path().join("shared");
        fs::create_dir(&shared)?;
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o770))?;
        MediaCache::open(&shared, &account)?;
        let media = shared.join("media");
        assert_eq!(
            (mode(&shared)?, mode(&media)?, mode(&media.join("a1"))?),
            (0o770, 0o700, 0o700)
        );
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

    #[test]
    fn concurrent_puts_to_same_key_keep_tracked_total_accurate() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let cache = MediaCache::with_capacity(dir.path(), &AccountId("a1".to_owned()), 16)?;
        std::thread::scope(|s| -> Result<(), StoreError> {
            let handles: Vec<_> = (0..4)
                .map(|_| {
                    let c = cache.clone();
                    s.spawn(move || -> Result<(), StoreError> {
                        for _ in 0..25 {
                            c.put("/same", b"12345678")?;
                        }
                        Ok(())
                    })
                })
                .collect();
            for h in handles {
                match h.join() {
                    Ok(res) => res?,
                    Err(_) => panic!("put thread panicked"),
                }
            }
            Ok(())
        })?;
        let tracked = *cache
            .total_bytes
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        assert_eq!(tracked, Some(8));
        assert_eq!(cache.size_bytes()?, 8);
        Ok(())
    }

    #[test]
    fn rejects_invalid_account_id() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        assert!(matches!(
            MediaCache::open(dir.path(), &AccountId("../evil".to_owned())),
            Err(StoreError::InvalidAccountId)
        ));
        Ok(())
    }

    #[test]
    fn overwrite_does_not_double_count_budget() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let cache = MediaCache::with_capacity(dir.path(), &AccountId("a1".to_owned()), 10)?;
        cache.put("/a", b"12345")?;
        cache.put("/b", b"67890")?;
        cache.put("/a", b"abcde")?;
        assert_eq!(cache.get("/a")?.as_deref(), Some(&b"abcde"[..]));
        assert_eq!(cache.get("/b")?.as_deref(), Some(&b"67890"[..]));
        assert_eq!(cache.size_bytes()?, 10);
        Ok(())
    }

    #[test]
    fn oversized_entry_and_legacy_files_respect_capacity() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let cache = MediaCache::with_capacity(dir.path(), &AccountId("a1".to_owned()), 10)?;
        let legacy = cache.root.join("12345678.bin");
        fs::write(&legacy, b"legacy")?;
        // Reopen so `total_bytes` scans the pre-existing legacy file on disk.
        let cache = MediaCache::with_capacity(dir.path(), &AccountId("a1".to_owned()), 10)?;
        cache.put("/a", b"123456")?;
        assert!(
            !legacy.exists(),
            "legacy file should be evicted on overflow"
        );
        cache.put("/big", &[b'x'; 20])?;
        assert!(cache.size_bytes()? <= 10, "size={}", cache.size_bytes()?);
        Ok(())
    }

    #[test]
    fn remove_all_succeeds_when_directory_is_missing() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let cache = MediaCache::with_capacity(dir.path(), &AccountId("a1".to_owned()), 10)?;
        fs::remove_dir_all(&cache.root)?;
        cache.remove_all()?;
        Ok(())
    }
}
