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
    let os = if cfg!(target_os = "macos") {
        Os::Mac
    } else if cfg!(target_os = "windows") {
        Os::Windows
    } else {
        Os::Unix
    };
    let get = |name: &str| std::env::var_os(name);
    resolve_data_dir(
        os,
        get("XDG_DATA_HOME").as_deref(),
        get("HOME").as_deref(),
        get("LOCALAPPDATA").as_deref(),
        get("APPDATA").as_deref(),
    )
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
}
