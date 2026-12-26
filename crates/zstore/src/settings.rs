//! Settings of the app as a whole, `<data_dir>/settings.json`.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::{StoreError, private};

/// Settings that belong to no Account. A setting that is missing from the file has its default.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppSettings {
    /// Show no desktop notifications, whatever the Account.
    #[serde(default)]
    pub notifications_muted: bool,
    /// The language of the interface. `None` follows the system.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
}

impl AppSettings {
    pub const FILE_NAME: &'static str = "settings.json";

    /// Loads the settings from `data_dir`; a missing file gives the defaults. On Unix, makes an
    /// existing settings file owner-only, and `data_dir` too if Piluz has stored data there.
    pub fn load(data_dir: &Path) -> Result<Self, StoreError> {
        let path = data_dir.join(Self::FILE_NAME);
        private::restrict_data_dir(data_dir);
        private::restrict(&path);
        match fs::read(&path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    /// Writes the settings atomically (temporary file, sync, then rename), owner-only on Unix.
    /// Creates `data_dir` if it is missing.
    pub fn save(&self, data_dir: &Path) -> Result<(), StoreError> {
        private::create_dir_all(data_dir)?;
        private::restrict_data_dir(data_dir);
        let bytes = serde_json::to_vec_pretty(self)?;
        private::write_atomic(&data_dir.join(Self::FILE_NAME), &bytes)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let data_dir = dir.path().join("piluz");
        assert_eq!(AppSettings::load(&data_dir)?, AppSettings::default());
        assert!(!data_dir.exists(), "loading creates nothing");
        for settings in [
            AppSettings {
                notifications_muted: true,
                locale: Some("es".to_owned()),
            },
            AppSettings::default(),
        ] {
            settings.save(&data_dir)?;
            assert_eq!(AppSettings::load(&data_dir)?, settings);
        }
        assert_eq!(fs::read_dir(&data_dir)?.count(), 1, "no temporary file");
        Ok(())
    }

    #[test]
    fn missing_and_unknown_settings_do_not_fail_a_load() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join(AppSettings::FILE_NAME);
        fs::write(&file, "{}")?;
        assert_eq!(AppSettings::load(dir.path())?, AppSettings::default());
        fs::write(&file, r#"{"notifications_muted": true, "from_later": 1}"#)?;
        assert!(AppSettings::load(dir.path())?.notifications_muted);
        fs::write(&file, "not json")?;
        assert!(matches!(
            AppSettings::load(dir.path()),
            Err(StoreError::Json(_))
        ));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn the_settings_file_is_owner_only() -> Result<(), StoreError> {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| -> std::io::Result<u32> {
            Ok(fs::metadata(path)?.permissions().mode() & 0o777)
        };
        let set = |path: &Path, mode| fs::set_permissions(path, fs::Permissions::from_mode(mode));
        let dir = tempfile::tempdir()?;
        let data_dir = dir.path().join("piluz");
        let file = data_dir.join(AppSettings::FILE_NAME);
        AppSettings::default().save(&data_dir)?;
        assert_eq!((mode(&data_dir)?, mode(&file)?), (0o700, 0o600));

        for save in [false, true] {
            set(&file, 0o644)?;
            if save {
                AppSettings::default().save(&data_dir)?;
            } else {
                AppSettings::load(&data_dir)?;
            }
            assert_eq!(mode(&file)?, 0o600);
        }

        // A directory with nothing but a `settings.json` can belong to another program.
        set(&data_dir, 0o755)?;
        AppSettings::load(&data_dir)?;
        assert_eq!(mode(&data_dir)?, 0o755);
        fs::write(data_dir.join(private::ACCOUNTS_FILE), "{}")?;
        AppSettings::load(&data_dir)?;
        assert_eq!(mode(&data_dir)?, 0o700);
        Ok(())
    }
}
