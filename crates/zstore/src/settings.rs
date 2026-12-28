//! Settings of the app as a whole, `<data_dir>/settings.json`.

use std::path::Path;

use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};

use crate::{StoreError, private};

/// Settings that belong to no Account. A setting that is missing from the file has its default.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppSettings {
    /// Show no desktop notifications, whatever the Account.
    #[serde(default)]
    pub notifications_muted: bool,
    /// The language of the interface. `None` follows the system.
    #[serde(
        default,
        deserialize_with = "locale_or_default",
        skip_serializing_if = "Option::is_none"
    )]
    pub locale: Option<String>,
    /// The sidebar's width in points. `None` is the default width.
    #[serde(
        default,
        deserialize_with = "sidebar_width_or_default",
        skip_serializing_if = "Option::is_none"
    )]
    pub sidebar_width: Option<u16>,
    /// The width in points of the Inbox's list beside the open Direct Message. `None` is the
    /// default width.
    #[serde(
        default,
        deserialize_with = "dm_list_width_or_default",
        skip_serializing_if = "Option::is_none"
    )]
    pub dm_list_width: Option<u16>,
}

fn locale_or_default<'de, D: Deserializer<'de>>(json: D) -> Result<Option<String>, D::Error> {
    valid_or_default("locale", "system language", json)
}

fn sidebar_width_or_default<'de, D: Deserializer<'de>>(json: D) -> Result<Option<u16>, D::Error> {
    valid_or_default("sidebar_width", "default width", json)
}

fn dm_list_width_or_default<'de, D: Deserializer<'de>>(json: D) -> Result<Option<u16>, D::Error> {
    valid_or_default("dm_list_width", "default width", json)
}

fn valid_or_default<'de, D: Deserializer<'de>, T: DeserializeOwned>(
    setting: &str,
    default: &str,
    json: D,
) -> Result<Option<T>, D::Error> {
    let value = serde_json::Value::deserialize(json)?;
    Ok(Option::deserialize(&value).unwrap_or_else(|_| {
        tracing::warn!(setting, %value, used = default, "a saved setting is not valid");
        None
    }))
}

impl AppSettings {
    pub const FILE_NAME: &'static str = "settings.json";

    /// Loads the settings from `data_dir`; a missing file gives the defaults. On Unix, makes an
    /// existing settings file owner-only, and `data_dir` too if Piluz has stored data there.
    pub fn load(data_dir: &Path) -> Result<Self, StoreError> {
        private::read_json_or_default(data_dir, Self::FILE_NAME).map(|(_, v)| v)
    }

    /// Writes the settings atomically (temporary file, sync, then rename), owner-only on Unix.
    /// Creates `data_dir` if it is missing.
    pub fn save(&self, data_dir: &Path) -> Result<(), StoreError> {
        private::write_json_atomic(data_dir, &data_dir.join(Self::FILE_NAME), self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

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
                sidebar_width: Some(311),
                dm_list_width: Some(205),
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

    /// `AppSettings` as 0.3.1 has it, which must still read what this version writes.
    #[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
    struct SettingsV0_3_1 {
        #[serde(default)]
        notifications_muted: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        locale: Option<String>,
    }

    #[test]
    fn pane_widths_go_to_0_3_1_and_back() -> Result<(), serde_json::Error> {
        let resized = AppSettings {
            notifications_muted: true,
            locale: Some("es".to_owned()),
            sidebar_width: Some(311),
            dm_list_width: Some(205),
        };
        let old: SettingsV0_3_1 = serde_json::from_str(&serde_json::to_string(&resized)?)?;
        let expected = SettingsV0_3_1 {
            notifications_muted: true,
            locale: Some("es".to_owned()),
        };
        assert_eq!(old, expected);
        // What 0.3.1 writes has no widths, so they are the defaults again.
        let back: AppSettings = serde_json::from_str(&serde_json::to_string(&old)?)?;
        let defaults = AppSettings {
            sidebar_width: None,
            dm_list_width: None,
            ..resized
        };
        assert_eq!(back, defaults);
        // Without a chosen width the file is what 0.3.1 writes, byte for byte.
        assert_eq!(serde_json::to_string(&back)?, serde_json::to_string(&old)?);
        Ok(())
    }

    #[test]
    fn an_invalid_setting_leaves_the_others_alone() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join(AppSettings::FILE_NAME);
        let saved = AppSettings {
            notifications_muted: true,
            locale: Some("es".to_owned()),
            sidebar_width: Some(311),
            dm_list_width: Some(205),
        };
        let load_with = |key: &str, invalid: &str| -> Result<AppSettings, StoreError> {
            let mut json = serde_json::to_value(&saved)?;
            json[key] = serde_json::from_str(invalid)?;
            fs::write(&file, serde_json::to_vec(&json)?)?;
            AppSettings::load(dir.path())
        };
        for invalid in ["300.5", "-1", "\"300\"", "70000", "[300]", "null"] {
            let expected = AppSettings {
                sidebar_width: None,
                ..saved.clone()
            };
            assert_eq!(load_with("sidebar_width", invalid)?, expected, "{invalid}");
            let expected = AppSettings {
                dm_list_width: None,
                ..saved.clone()
            };
            assert_eq!(load_with("dm_list_width", invalid)?, expected, "{invalid}");
        }
        let expected = AppSettings {
            locale: None,
            ..saved.clone()
        };
        assert_eq!(load_with("locale", "5")?, expected);
        for (valid, width) in [("0", 0), ("65535", u16::MAX)] {
            assert_eq!(
                load_with("sidebar_width", valid)?.sidebar_width,
                Some(width)
            );
        }
        Ok(())
    }

    #[test]
    fn a_file_from_0_3_1_loads() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let old = SettingsV0_3_1 {
            notifications_muted: true,
            locale: Some("es".to_owned()),
        };
        let file = dir.path().join(AppSettings::FILE_NAME);
        fs::write(file, serde_json::to_vec_pretty(&old)?)?;
        let expected = AppSettings {
            notifications_muted: true,
            locale: Some("es".to_owned()),
            sidebar_width: None,
            dm_list_width: None,
        };
        assert_eq!(AppSettings::load(dir.path())?, expected);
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
