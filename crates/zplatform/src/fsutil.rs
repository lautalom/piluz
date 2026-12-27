//! Private-file helpers shared by the updater state file and the URL scheme consent store.
//!
//! Files are created owner-only (`0o600`) on Unix. Replacement goes through a temporary file in
//! the same directory followed by a rename, so readers never see a half-written file. Reads go
//! through [`read_private_bounded`], which refuses symlinks, non-regular files, and files over a
//! size cap.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

/// Size cap for small private JSON files such as the consent record and update state.
pub(crate) const MAX_PRIVATE_FILE_BYTES: u64 = 64 * 1024;

/// How many fresh temporary names [`create_private_temp`] tries before giving up.
const TEMP_CREATE_ATTEMPTS: usize = 16;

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

/// Creates an owner-only temporary file in `dir` (see [`temp_path_in`]), picking a new name when
/// one already exists, up to [`TEMP_CREATE_ATTEMPTS`] times.
pub(crate) fn create_private_temp(
    dir: &Path,
    stem: &str,
    suffix: &str,
) -> io::Result<(PathBuf, File)> {
    create_first_free(|| temp_path_in(dir, stem, suffix))
}

/// Creates the first path from `next_path` that does not exist yet, trying at most
/// [`TEMP_CREATE_ATTEMPTS`] paths.
fn create_first_free(mut next_path: impl FnMut() -> PathBuf) -> io::Result<(PathBuf, File)> {
    let mut last_err = None;
    for _ in 0..TEMP_CREATE_ATTEMPTS {
        let path = next_path();
        match create_private_new(&path) {
            Ok(file) => return Ok((path, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => last_err = Some(e),
            Err(e) => return Err(e),
        }
    }
    Err(last_err.unwrap_or_else(|| io::Error::from(io::ErrorKind::AlreadyExists)))
}

/// Reads the regular file at `path`, refusing symlinks, FIFOs, devices, and directories, and
/// failing with [`io::ErrorKind::InvalidData`] when it holds more than `max_bytes`.
///
/// The file type is checked before opening, so a FIFO cannot block the read. On Unix the
/// opened file must be the same inode that was checked, so swapping in a symlink between the
/// check and the open is caught.
pub(crate) fn read_private_bounded(path: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
    let checked = fs::symlink_metadata(path)?;
    if !checked.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    let file = File::open(path)?;
    let opened = file.metadata()?;
    if !opened.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (opened.dev(), opened.ino()) != (checked.dev(), checked.ino()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "file changed while opening",
            ));
        }
    }
    let mut bytes = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file exceeds size limit",
        ));
    }
    Ok(bytes)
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

/// Creates `dir` (and any missing parents), owner-only (`0o700`) on Unix.
pub(crate) fn create_private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)
}

/// Replaces `path` with `bytes`: writes an owner-only temporary file next to it, syncs it, and
/// renames it over `path`. Creates the parent directory if it is missing, owner-only (`0o700`) on
/// Unix. On failure the temporary file is removed and `path` is left as it was.
pub(crate) fn write_private_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    create_private_dir(dir)?;
    let (temp, mut file) = create_private_temp(dir, "piluz-write", ".tmp")?;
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
            let nested = dir.path().join("nested");
            assert_eq!(fs::metadata(nested)?.permissions().mode() & 0o777, 0o700);
        }
        Ok(())
    }

    #[test]
    fn bounded_read_returns_contents_up_to_the_cap() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("state.json");
        fs::write(&path, b"12345")?;
        assert_eq!(read_private_bounded(&path, 5)?, b"12345");
        let err = read_private_bounded(&path, 4).err();
        assert_eq!(err.map(|e| e.kind()), Some(io::ErrorKind::InvalidData));
        let missing = read_private_bounded(&dir.path().join("missing"), 5).err();
        assert_eq!(missing.map(|e| e.kind()), Some(io::ErrorKind::NotFound));
        Ok(())
    }

    #[test]
    fn bounded_read_refuses_oversized_files() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("big.json");
        fs::write(&path, vec![b'x'; MAX_PRIVATE_FILE_BYTES as usize + 1])?;
        let err = read_private_bounded(&path, MAX_PRIVATE_FILE_BYTES).err();
        assert_eq!(err.map(|e| e.kind()), Some(io::ErrorKind::InvalidData));
        Ok(())
    }

    #[test]
    fn bounded_read_refuses_directories() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let err = read_private_bounded(dir.path(), MAX_PRIVATE_FILE_BYTES).err();
        assert_eq!(err.map(|e| e.kind()), Some(io::ErrorKind::InvalidInput));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn bounded_read_refuses_symlinks() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let target = dir.path().join("target.json");
        let link = dir.path().join("link.json");
        fs::write(&target, b"{}")?;
        std::os::unix::fs::symlink(&target, &link)?;
        let err = read_private_bounded(&link, MAX_PRIVATE_FILE_BYTES).err();
        assert_eq!(err.map(|e| e.kind()), Some(io::ErrorKind::InvalidInput));
        // A dangling symlink is refused the same way, not reported missing.
        fs::remove_file(&target)?;
        let err = read_private_bounded(&link, MAX_PRIVATE_FILE_BYTES).err();
        assert_eq!(err.map(|e| e.kind()), Some(io::ErrorKind::InvalidInput));
        Ok(())
    }

    #[test]
    fn temp_creation_skips_existing_names() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let (first, _f1) = create_private_temp(dir.path(), "t", ".tmp")?;
        let (second, _f2) = create_private_temp(dir.path(), "t", ".tmp")?;
        assert_ne!(first, second);
        assert!(first.exists() && second.exists());

        // Taken names are skipped until a free one comes up.
        let mut names = vec![first.clone(), second.clone(), dir.path().join("free")].into_iter();
        let (picked, _f3) = create_first_free(|| names.next().unwrap_or_default())?;
        assert_eq!(picked, dir.path().join("free"));

        // Giving up after the attempt bound reports AlreadyExists.
        let err = create_first_free(|| first.clone()).err();
        assert_eq!(err.map(|e| e.kind()), Some(io::ErrorKind::AlreadyExists));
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

    #[cfg(unix)]
    #[test]
    fn bounded_read_refuses_fifo_without_blocking() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let fifo = dir.path().join("pipe");
        let status = std::process::Command::new("mkfifo").arg(&fifo).status()?;
        assert!(status.success(), "mkfifo failed: {status}");
        let (tx, rx) = std::sync::mpsc::channel();
        let fifo_thread = fifo.clone();
        std::thread::spawn(move || {
            let _ = tx.send(read_private_bounded(&fifo_thread, MAX_PRIVATE_FILE_BYTES));
        });
        let res = rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "fifo read blocked"))?;
        assert_eq!(
            res.err().map(|e| e.kind()),
            Some(io::ErrorKind::InvalidInput)
        );
        Ok(())
    }

    #[test]
    fn atomic_write_cleans_up_temp_file_when_rename_fails() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let target = dir.path().join("target_dir");
        fs::create_dir(&target)?;
        assert!(write_private_atomic(&target, b"data").is_err());
        assert!(target.is_dir());
        assert_eq!(fs::read_dir(&target)?.count(), 0);
        assert_eq!(fs::read_dir(dir.path())?.count(), 1);
        Ok(())
    }
}
