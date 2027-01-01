//! Owner-only directories and files.
//!
//! On Unix, directories are 0700 and files 0600, whatever the umask is. The data directory can
//! be one the user already had, so see [`restrict_data_dir`] for that one. On Windows the data
//! directory inherits a per-user ACL from `%LOCALAPPDATA%`, so nothing is set there.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// What Piluz stores directly in the data directory.
pub(crate) const ACCOUNTS_FILE: &str = "accounts.json";
pub(crate) const ACCOUNTS_DIR: &str = "accounts";
pub(crate) const MEDIA_DIR: &str = "media";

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
pub(crate) fn restrict(path: &Path) {
    log_failure(try_restrict(path));
}

/// [`restrict`] for each file directly in `dir`. Symbolic links are left alone. However many
/// files fail, one failure is logged.
pub(crate) fn restrict_files_in(dir: &Path) {
    log_failure((|| {
        let mut result = Ok(());
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            if entry.file_type()?.is_file() {
                result = result.and(try_restrict(&entry.path()));
            }
        }
        result
    })());
}

/// [`restrict`] for the data directory, but only if Piluz has stored something in it. Otherwise
/// it can be a directory the user already had, such as the home directory, that others need to
/// reach. Call this before creating anything in `data_dir`. One that does not exist yet needs
/// no call, because [`create_dir_all`] makes it owner-only.
pub(crate) fn restrict_data_dir(data_dir: &Path) {
    if data_dir.join(ACCOUNTS_FILE).is_file()
        || data_dir.join(ACCOUNTS_DIR).is_dir()
        || data_dir.join(MEDIA_DIR).is_dir()
    {
        restrict(data_dir);
    }
}

fn log_failure(result: io::Result<()>) {
    if let Err(e) = result {
        // Never the path, which holds the home directory.
        tracing::warn!(error = ?e.kind(), "could not make stored data owner-only");
    }
}

#[cfg(unix)]
fn try_restrict(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    const STICKY: u32 = 0o1000;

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
}

#[cfg(not(unix))]
fn try_restrict(_path: &Path) -> io::Result<()> {
    Ok(())
}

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
///
/// If `path` is a symbolic link to a missing file, SQLite creates that file with the umask's
/// mode, so call [`restrict`] on `path` again once the database is open.
#[cfg(unix)]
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

#[cfg(not(unix))]
pub(crate) fn prepare_database(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// Replaces `path` with `bytes`: writes an owner-only temporary file next to it, syncs it, and
/// renames it over `path`. On failure the temporary file is removed and `path` stays as it was.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomic_inner(path, bytes, true)
}

/// Replaces `path` with `bytes` atomically without flushing (`sync_all`), for ephemeral
/// per-process files that do not require durability across power loss.
pub(crate) fn write_atomic_nosync(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomic_inner(path, bytes, false)
}

fn write_atomic_inner(path: &Path, bytes: &[u8], sync: bool) -> io::Result<()> {
    let (temp, mut file) = create_temp(path)?;
    let written = file
        .write_all(bytes)
        .and_then(|()| if sync { file.sync_all() } else { Ok(()) });
    drop(file);
    let result = written.and_then(|()| fs::rename(&temp, path));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// Reads a JSON file from `data_dir`, returning `T::default()` if it does not exist.
/// On Unix, restricts an existing file to owner-only and `data_dir` when it holds Piluz data.
pub(crate) fn read_json_or_default<T: serde::de::DeserializeOwned + Default>(
    data_dir: &Path,
    file_name: &str,
) -> Result<(std::path::PathBuf, T), crate::StoreError> {
    let path = data_dir.join(file_name);
    restrict_data_dir(data_dir);
    restrict(&path);
    let value = match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice::<T>(&bytes)?,
        Err(e) if e.kind() == ErrorKind::NotFound => T::default(),
        Err(e) => return Err(e.into()),
    };
    Ok((path, value))
}

/// Writes `value` as pretty JSON to `path` atomically, creating `data_dir` if needed.
pub(crate) fn write_json_atomic<T: serde::Serialize>(
    data_dir: &Path,
    path: &Path,
    value: &T,
) -> Result<(), crate::StoreError> {
    create_dir_all(data_dir)?;
    restrict_data_dir(data_dir);
    write_atomic(path, &serde_json::to_vec_pretty(value)?)?;
    Ok(())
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
    fn a_data_dir_is_tightened_only_once_it_holds_piluz_files() -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        for mode in [0o755, 0o770] {
            for name in [ACCOUNTS_FILE, ACCOUNTS_DIR, MEDIA_DIR] {
                let dir = tempfile::tempdir()?;
                let restricted = || -> io::Result<u32> {
                    restrict_data_dir(dir.path());
                    Ok(fs::metadata(dir.path())?.permissions().mode() & 0o777)
                };
                fs::set_permissions(dir.path(), fs::Permissions::from_mode(mode))?;
                assert_eq!(restricted()?, mode, "empty");
                fs::write(dir.path().join("notes.txt"), "mine")?;
                assert_eq!(restricted()?, mode, "with unrelated files");

                let path = dir.path().join(name);
                if name == ACCOUNTS_FILE {
                    fs::write(path, "{}")?;
                } else {
                    fs::create_dir(path)?;
                }
                assert_eq!(restricted()?, 0o700, "with {name}");
            }
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn restrict_files_in_skips_directories_and_links() -> io::Result<()> {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = tempfile::tempdir()?;
        let inside = dir.path().join("inside");
        let nested = inside.join("nested");
        let file = inside.join("file");
        let target = dir.path().join("target");
        fs::create_dir_all(&nested)?;
        fs::write(&file, "x")?;
        fs::write(&target, "x")?;
        symlink(&target, inside.join("link"))?;
        fs::set_permissions(&nested, fs::Permissions::from_mode(0o755))?;
        for path in [&file, &target] {
            fs::set_permissions(path, fs::Permissions::from_mode(0o644))?;
        }

        restrict_files_in(&inside);
        for (path, mode) in [(&file, 0o600), (&nested, 0o755), (&target, 0o644)] {
            assert_eq!(fs::metadata(path)?.permissions().mode() & 0o777, mode);
        }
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
