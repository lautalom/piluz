//! Private-file helpers shared by the updater state file and the URL scheme consent store.
//!
//! Files are created owner-only (`0o600`) on Unix. Replacement goes through a temporary file in
//! the same directory followed by a rename, so readers never see a half-written file.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

/// Creates `path` exclusively (failing if it exists), readable and writable only by the owner
/// on Unix.
pub(crate) fn create_private_new(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

/// A path for a temporary file in `dir` that no other call in this process will pick. The
/// name starts with `.` and ends with `suffix`.
pub(crate) fn temp_path_in(dir: &Path, stem: &str, suffix: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let n = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
    dir.join(format!(
        ".{stem}-{}-{nanos}-{n}{suffix}",
        std::process::id()
    ))
}

/// Deletes the file at `path` when dropped unless [`TempFileGuard::keep`] was called.
pub(crate) struct TempFileGuard {
    path: Option<PathBuf>,
}

impl TempFileGuard {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    pub(crate) fn keep(mut self) {
        self.path = None;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = fs::remove_file(path);
        }
    }
}

/// Replaces `path` with `bytes`: writes an owner-only temporary file next to it, syncs it, and
/// renames it over `path`. Creates the parent directory if it is missing. On failure the
/// temporary file is removed and `path` is left as it was.
pub(crate) fn write_private_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    fs::create_dir_all(dir)?;
    let temp = temp_path_in(dir, "piluz-write", ".tmp");
    let mut file = create_private_new(&temp)?;
    let guard = TempFileGuard::new(temp.clone());
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&temp, path)?;
    guard.keep();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_replaces_and_leaves_no_temp_files() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("nested").join("state.json");
        write_private_atomic(&path, b"one")?;
        write_private_atomic(&path, b"two")?;
        assert_eq!(fs::read(&path)?, b"two");
        let entries = fs::read_dir(path.parent().unwrap_or(dir.path()))?.count();
        assert_eq!(entries, 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o600);
        }
        Ok(())
    }

    #[test]
    fn guard_removes_file_unless_kept() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let dropped = dir.path().join("a");
        let kept = dir.path().join("b");
        fs::write(&dropped, b"x")?;
        fs::write(&kept, b"x")?;
        drop(TempFileGuard::new(dropped.clone()));
        TempFileGuard::new(kept.clone()).keep();
        assert!(!dropped.exists());
        assert!(kept.exists());
        Ok(())
    }
}
