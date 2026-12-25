//! Owner-only directories and files.
//!
//! On Unix, directories are 0700 and files 0600, whatever the umask is. On Windows the data
//! directory inherits a per-user ACL from `%LOCALAPPDATA%`, so nothing is set there.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Creates `path` and any missing parent, each owner-only. Existing directories keep their
/// mode; see [`restrict`].
pub(crate) fn create_dir_all(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

/// Takes group and other permissions away from an existing file or directory.
///
/// A missing path is left alone, and so is a directory with the sticky bit, because that marks
/// a shared one such as `/tmp`. A failure is logged and not returned: some filesystems have no
/// modes, and the user should still be able to open their data there.
#[cfg(unix)]
pub(crate) fn restrict(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    const STICKY: u32 = 0o1000;

    let result = (|| {
        let meta = match fs::metadata(path) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            meta => meta?,
        };
        let mode = meta.permissions().mode();
        let private = match (meta.is_dir(), meta.is_file()) {
            (true, _) if mode & STICKY == 0 => 0o700,
            (_, true) => 0o600,
            _ => return Ok(()),
        };
        if mode & 0o077 == 0 {
            return Ok(());
        }
        fs::set_permissions(path, fs::Permissions::from_mode(private))
    })();
    if let Err(e) = result {
        // Never the path, which holds the home directory.
        tracing::warn!(error = ?e.kind(), "could not make stored data owner-only");
    }
}

#[cfg(not(unix))]
pub(crate) fn restrict(_path: &Path) {}

/// Creates `path` for writing, owner-only, and fails if it exists.
fn create_new(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

/// Makes sure the database at `path` is an owner-only file before SQLite opens it. SQLite
/// accepts an empty file as a new database and gives `-wal` and `-shm` the database's mode.
pub(crate) fn prepare_database(path: &Path) -> io::Result<()> {
    match create_new(path) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            restrict(path);
            for suffix in ["-wal", "-shm"] {
                let mut side = path.as_os_str().to_owned();
                side.push(suffix);
                restrict(Path::new(&side));
            }
            Ok(())
        }
        Err(e) => Err(e),
    }
}

/// Replaces `path` with `bytes`: writes an owner-only temporary file next to it, syncs it, and
/// renames it over `path`. On failure the temporary file is removed and `path` stays as it was.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let (temp, mut file) = create_temp(path)?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    let result = written.and_then(|()| fs::rename(&temp, path));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// A new temporary file in the directory of `path`. Skips names that a crashed run with the same
/// process ID left behind.
fn create_temp(path: &Path) -> io::Result<(PathBuf, File)> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let temp = path.with_file_name(format!(".zstore-{}-{n}.tmp", std::process::id()));
        match create_new(&temp) {
            Ok(file) => return Ok((temp, file)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_replaces_and_leaves_no_temporary_file() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("state");
        write_atomic(&path, b"one")?;
        write_atomic(&path, b"two")?;
        assert_eq!(fs::read(&path)?, b"two");
        // Renaming over a directory fails.
        let blocked = dir.path().join("blocked");
        fs::create_dir(&blocked)?;
        assert!(write_atomic(&blocked, b"x").is_err());
        assert_eq!(fs::read_dir(dir.path())?.count(), 2);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn restrict_skips_missing_and_shared_paths() -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir()?;
        restrict(&dir.path().join("missing"));
        let shared = dir.path().join("shared");
        fs::create_dir(&shared)?;
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o1777))?;
        restrict(&shared);
        assert_eq!(fs::metadata(&shared)?.permissions().mode() & 0o7777, 0o1777);
        Ok(())
    }
}
