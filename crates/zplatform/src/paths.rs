//! Per-user data directory resolution.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use crate::PlatformError;

const MISSING_HOME: &str = "home directory environment variable is not set";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Os {
    Unix,
    Mac,
    Windows,
}

/// Returns the directory where Piluz keeps per-Account databases and other app data.
///
/// - Linux and other Unix: `$XDG_DATA_HOME/piluz`, else `$HOME/.local/share/piluz`. A relative
///   `XDG_DATA_HOME` is ignored, as the XDG Base Directory specification requires.
/// - macOS: `$HOME/Library/Application Support/Piluz`.
/// - Windows: `%LOCALAPPDATA%\Piluz`, else `%APPDATA%\Piluz`.
///
/// The directory is not created.
pub fn default_data_dir() -> Result<PathBuf, PlatformError> {
    let os = current_os();
    let get = |name: &str| std::env::var_os(name);
    resolve_data_dir(
        os,
        get("XDG_DATA_HOME").as_deref(),
        get("HOME").as_deref(),
        get("LOCALAPPDATA").as_deref(),
        get("APPDATA").as_deref(),
    )
}

/// Returns the OS default Downloads directory for the current user.
///
/// - Linux and other Unix: `$XDG_DOWNLOAD_DIR` if absolute, else `XDG_DOWNLOAD_DIR` from
///   `$XDG_CONFIG_HOME/user-dirs.dirs` (defaulting to `$HOME/.config/user-dirs.dirs`), else
///   `$HOME/Downloads`.
/// - macOS: `$HOME/Downloads`.
/// - Windows: `%USERPROFILE%\Downloads`, else `%HOMEDRIVE%%HOMEPATH%\Downloads`, else
///   `%HOME%\Downloads`.
///
/// The directory is not created.
pub fn default_downloads_dir() -> Result<PathBuf, PlatformError> {
    let os = current_os();
    let get = |name: &str| std::env::var_os(name);
    let xdg_config_home = get("XDG_CONFIG_HOME");
    let home = get("HOME");
    let user_dirs = (os == Os::Unix)
        .then(|| read_user_dirs(xdg_config_home.as_deref(), home.as_deref()))
        .flatten();
    resolve_downloads_dir(
        os,
        get("XDG_DOWNLOAD_DIR").as_deref(),
        user_dirs.as_deref(),
        home.as_deref(),
        get("USERPROFILE").as_deref(),
        get("HOMEDRIVE").as_deref(),
        get("HOMEPATH").as_deref(),
    )
}

/// Resolves the effective download directory: returns `configured` when it is non-blank,
/// absolute, and points to an existing directory, otherwise falls back to
/// [`default_downloads_dir`].
pub fn resolve_download_dir(configured: Option<&str>) -> Result<PathBuf, PlatformError> {
    if let Some(raw) = configured.filter(|s| !s.trim().is_empty()) {
        let candidate = PathBuf::from(raw);
        if candidate.is_absolute() && candidate.is_dir() {
            return Ok(candidate);
        }
    }
    default_downloads_dir()
}

fn read_user_dirs(xdg_config_home: Option<&OsStr>, home: Option<&OsStr>) -> Option<String> {
    let config_dir = non_empty(xdg_config_home)
        .filter(|x| Path::new(x).is_absolute())
        .map(PathBuf::from)
        .or_else(|| non_empty(home).map(|h| PathBuf::from(h).join(".config")))?;
    let path = config_dir.join("user-dirs.dirs");
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if !meta.file_type().is_file() || meta.len() > 64 * 1024 {
        return None;
    }
    std::fs::read_to_string(&path).ok()
}

fn parse_xdg_download_dir(contents: &str, home: Option<&OsStr>) -> Option<PathBuf> {
    for line in contents.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with('#') || trimmed.is_empty() {
            continue;
        }
        let Some(rest) = trimmed.strip_prefix("XDG_DOWNLOAD_DIR=") else {
            continue;
        };
        let value = rest.trim();
        let unquoted = value
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .or_else(|| value.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
            .unwrap_or(value);
        let expanded = if let Some(rel) = unquoted
            .strip_prefix("$HOME/")
            .or_else(|| unquoted.strip_prefix("${HOME}/"))
        {
            let h = non_empty(home)?;
            PathBuf::from(h).join(rel)
        } else if unquoted == "$HOME" || unquoted == "${HOME}" {
            PathBuf::from(non_empty(home)?)
        } else {
            PathBuf::from(unquoted)
        };
        if expanded.is_absolute() {
            return Some(expanded);
        }
    }
    None
}

fn current_os() -> Os {
    if cfg!(target_os = "macos") {
        Os::Mac
    } else if cfg!(target_os = "windows") {
        Os::Windows
    } else {
        Os::Unix
    }
}

fn non_empty(value: Option<&OsStr>) -> Option<&OsStr> {
    value.filter(|v| !v.is_empty())
}

fn resolve_data_dir(
    os: Os,
    xdg_data_home: Option<&OsStr>,
    home: Option<&OsStr>,
    local_app_data: Option<&OsStr>,
    app_data: Option<&OsStr>,
) -> Result<PathBuf, PlatformError> {
    let missing = PlatformError::Unavailable(MISSING_HOME);
    match os {
        Os::Unix => {
            if let Some(xdg) = non_empty(xdg_data_home).filter(|x| Path::new(x).is_absolute()) {
                return Ok(PathBuf::from(xdg).join("piluz"));
            }
            let home = non_empty(home).ok_or(missing)?;
            Ok(PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("piluz"))
        }
        Os::Mac => {
            let home = non_empty(home).ok_or(missing)?;
            Ok(PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("Piluz"))
        }
        Os::Windows => {
            let base = non_empty(local_app_data)
                .or(non_empty(app_data))
                .ok_or(missing)?;
            Ok(PathBuf::from(base).join("Piluz"))
        }
    }
}

fn resolve_downloads_dir(
    os: Os,
    xdg_download_dir: Option<&OsStr>,
    user_dirs_contents: Option<&str>,
    home: Option<&OsStr>,
    user_profile: Option<&OsStr>,
    home_drive: Option<&OsStr>,
    home_path: Option<&OsStr>,
) -> Result<PathBuf, PlatformError> {
    let missing = PlatformError::Unavailable(MISSING_HOME);
    match os {
        Os::Unix => {
            if let Some(xdg) = non_empty(xdg_download_dir).filter(|x| Path::new(x).is_absolute()) {
                return Ok(PathBuf::from(xdg));
            }
            if let Some(parsed) = user_dirs_contents.and_then(|c| parse_xdg_download_dir(c, home)) {
                return Ok(parsed);
            }
            let home = non_empty(home).ok_or(missing)?;
            Ok(PathBuf::from(home).join("Downloads"))
        }
        Os::Mac => {
            let home = non_empty(home).ok_or(missing)?;
            Ok(PathBuf::from(home).join("Downloads"))
        }
        Os::Windows => {
            if let Some(profile) = non_empty(user_profile) {
                return Ok(PathBuf::from(profile).join("Downloads"));
            }
            if let (Some(drive), Some(path)) = (non_empty(home_drive), non_empty(home_path)) {
                let mut combined = drive.to_os_string();
                combined.push(path);
                return Ok(PathBuf::from(combined).join("Downloads"));
            }
            let home = non_empty(home).ok_or(missing)?;
            Ok(PathBuf::from(home).join("Downloads"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &str) -> Option<&OsStr> {
        Some(OsStr::new(v))
    }

    // `/x/data` has no drive letter, so Windows does not call it absolute.
    #[cfg(unix)]
    #[test]
    fn linux_prefers_xdg_data_home() -> Result<(), PlatformError> {
        let dir = resolve_data_dir(Os::Unix, s("/x/data"), s("/home/u"), None, None)?;
        assert_eq!(dir, PathBuf::from("/x/data/piluz"));
        Ok(())
    }

    #[test]
    fn linux_falls_back_to_home_when_xdg_missing_or_empty() -> Result<(), PlatformError> {
        let expected = PathBuf::from("/home/u/.local/share/piluz");
        assert_eq!(
            resolve_data_dir(Os::Unix, None, s("/home/u"), None, None)?,
            expected
        );
        assert_eq!(
            resolve_data_dir(Os::Unix, s(""), s("/home/u"), None, None)?,
            expected
        );
        Ok(())
    }

    #[test]
    fn linux_ignores_relative_xdg_data_home() -> Result<(), PlatformError> {
        let expected = PathBuf::from("/home/u/.local/share/piluz");
        for relative in ["data", "./data", "../data", "~/data"] {
            assert_eq!(
                resolve_data_dir(Os::Unix, s(relative), s("/home/u"), None, None)?,
                expected,
                "{relative}"
            );
        }
        Ok(())
    }

    #[test]
    fn linux_without_home_is_unavailable() {
        for home in [None, s("")] {
            let err = resolve_data_dir(Os::Unix, None, home, None, None).err();
            assert!(matches!(err, Some(PlatformError::Unavailable(m)) if m == MISSING_HOME));
        }
    }

    #[test]
    fn macos_uses_application_support() -> Result<(), PlatformError> {
        let dir = resolve_data_dir(Os::Mac, s("/ignored"), s("/Users/u"), None, None)?;
        assert_eq!(
            dir,
            PathBuf::from("/Users/u/Library/Application Support/Piluz")
        );
        Ok(())
    }

    #[test]
    fn macos_without_home_is_unavailable() {
        for home in [None, s("")] {
            assert!(resolve_data_dir(Os::Mac, None, home, None, None).is_err());
        }
    }

    #[test]
    fn windows_prefers_local_app_data_then_app_data() -> Result<(), PlatformError> {
        let local = resolve_data_dir(Os::Windows, None, None, s("C:\\L"), s("C:\\A"))?;
        assert_eq!(local, PathBuf::from("C:\\L").join("Piluz"));
        for empty_local in [None, s("")] {
            let roaming = resolve_data_dir(Os::Windows, None, None, empty_local, s("C:\\A"))?;
            assert_eq!(roaming, PathBuf::from("C:\\A").join("Piluz"));
        }
        Ok(())
    }

    #[test]
    fn windows_without_variables_is_unavailable() {
        let err = resolve_data_dir(Os::Windows, None, s("/home/u"), s(""), None).err();
        assert!(matches!(err, Some(PlatformError::Unavailable(m)) if m == MISSING_HOME));
    }

    #[cfg(unix)]
    #[test]
    fn linux_downloads_prefers_xdg_download_dir() -> Result<(), PlatformError> {
        let dir = resolve_downloads_dir(
            Os::Unix,
            s("/x/dl"),
            Some("XDG_DOWNLOAD_DIR=\"$HOME/Descargas\"\n"),
            s("/home/u"),
            None,
            None,
            None,
        )?;
        assert_eq!(dir, PathBuf::from("/x/dl"));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn linux_downloads_parses_user_dirs_file() -> Result<(), PlatformError> {
        let contents = "\
# Commented out:
# XDG_DOWNLOAD_DIR=\"$HOME/Ignored\"
XDG_DESKTOP_DIR=\"$HOME/Desktop\"
  XDG_DOWNLOAD_DIR=\"$HOME/Descargas\"
";
        let dir = resolve_downloads_dir(
            Os::Unix,
            None,
            Some(contents),
            s("/home/u"),
            None,
            None,
            None,
        )?;
        assert_eq!(dir, PathBuf::from("/home/u/Descargas"));

        let abs = resolve_downloads_dir(
            Os::Unix,
            None,
            Some("XDG_DOWNLOAD_DIR=\"/mnt/dl\"\n"),
            s("/home/u"),
            None,
            None,
            None,
        )?;
        assert_eq!(abs, PathBuf::from("/mnt/dl"));

        // Relative path in user-dirs.dirs is ignored.
        let rel = resolve_downloads_dir(
            Os::Unix,
            None,
            Some("XDG_DOWNLOAD_DIR=\"relative/dir\"\n"),
            s("/home/u"),
            None,
            None,
            None,
        )?;
        assert_eq!(rel, PathBuf::from("/home/u/Downloads"));
        Ok(())
    }

    #[test]
    fn linux_downloads_falls_back_to_home_downloads() -> Result<(), PlatformError> {
        let expected = PathBuf::from("/home/u/Downloads");
        assert_eq!(
            resolve_downloads_dir(Os::Unix, None, None, s("/home/u"), None, None, None)?,
            expected
        );
        assert_eq!(
            resolve_downloads_dir(
                Os::Unix,
                s("relative"),
                None,
                s("/home/u"),
                None,
                None,
                None
            )?,
            expected
        );
        Ok(())
    }

    #[test]
    fn macos_downloads_uses_home_downloads() -> Result<(), PlatformError> {
        let dir = resolve_downloads_dir(
            Os::Mac,
            s("/ignored"),
            None,
            s("/Users/u"),
            None,
            None,
            None,
        )?;
        assert_eq!(dir, PathBuf::from("/Users/u/Downloads"));
        Ok(())
    }

    #[test]
    fn windows_downloads_prefers_userprofile_then_homedrive_homepath() -> Result<(), PlatformError>
    {
        let profile = resolve_downloads_dir(
            Os::Windows,
            None,
            None,
            None,
            s("C:\\Users\\u"),
            Some(OsStr::new("D:")),
            Some(OsStr::new("\\other")),
        )?;
        assert_eq!(profile, PathBuf::from("C:\\Users\\u").join("Downloads"));

        let drive_path = resolve_downloads_dir(
            Os::Windows,
            None,
            None,
            None,
            s(""),
            s("C:"),
            s("\\Users\\u"),
        )?;
        assert_eq!(drive_path, PathBuf::from("C:\\Users\\u").join("Downloads"));
        Ok(())
    }

    #[test]
    fn resolve_download_dir_uses_existing_dir_and_falls_back_otherwise()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let custom = dir.path().join("custom");
        std::fs::create_dir(&custom)?;
        let custom_str = custom.to_string_lossy().into_owned();

        assert_eq!(resolve_download_dir(Some(&custom_str))?, custom);

        // Leading/trailing whitespace in a real directory name is preserved.
        let spaced = dir.path().join(" spaced ");
        std::fs::create_dir(&spaced)?;
        let spaced_str = spaced.to_string_lossy().into_owned();
        assert_eq!(resolve_download_dir(Some(&spaced_str))?, spaced);

        let fallback = default_downloads_dir()?;
        assert_eq!(resolve_download_dir(None)?, fallback);
        assert_eq!(resolve_download_dir(Some("   "))?, fallback);
        // Relative paths are rejected even if a matching directory exists.
        assert_eq!(resolve_download_dir(Some("crates"))?, fallback);

        let missing = dir.path().join("does-not-exist");
        assert_eq!(
            resolve_download_dir(Some(&missing.to_string_lossy()))?,
            fallback
        );

        let file = dir.path().join("not-a-dir");
        std::fs::write(&file, b"hi")?;
        assert_eq!(
            resolve_download_dir(Some(&file.to_string_lossy()))?,
            fallback
        );
        Ok(())
    }
}
