//! Applying and saving `settings.json`, and the language of the views.

use std::path::Path;

use zmodel::UserPreferences;
use zstore::AppSettings;
use zui::SettingsChange;

use super::AppHost;

/// The saved settings, or the defaults when they cannot be read. The app starts either way.
pub(super) fn load(data_dir: &Path) -> AppSettings {
    let mut settings = AppSettings::load(data_dir).unwrap_or_else(|err| {
        tracing::warn!(error = %err, "could not read the settings, using the defaults");
        AppSettings::default()
    });
    // A later version can have languages that this one does not.
    if let Some(value) = settings
        .prefs
        .locale
        .take_if(|id| !zui::offers_language(id))
    {
        tracing::warn!(
            setting = "locale",
            value,
            used = "the system's language",
            "the saved language is not one of this version's"
        );
    }
    for (setting, width, clamped) in [
        (
            "sidebar_width",
            settings.prefs.sidebar_width,
            settings
                .prefs
                .sidebar_width
                .map(UserPreferences::clamp_pane_width),
        ),
        (
            "dm_list_width",
            settings.prefs.dm_list_width,
            settings
                .prefs
                .dm_list_width
                .map(UserPreferences::clamp_pane_width),
        ),
        (
            "compact_topic_name_width",
            settings.prefs.compact_topic_name_width,
            settings
                .prefs
                .compact_topic_name_width
                .map(UserPreferences::clamp_compact_topic_name_width),
        ),
    ] {
        if let (Some(value), Some(used)) = (width, clamped)
            && used != f32::from(value)
        {
            tracing::warn!(setting, value, used, "a saved pane width is out of range");
        }
    }
    if let Some(pct) = settings.prefs.font_size_percent {
        let used = UserPreferences::clamp_font_size(pct);
        if used != pct {
            tracing::warn!(
                setting = "font_size_percent",
                value = pct,
                used,
                "a saved font size is out of range"
            );
        }
    }
    if let Some(size) = settings.prefs.sidebar_section_font_size {
        let used = UserPreferences::clamp_sidebar_section_font_size(size);
        if used != size {
            tracing::warn!(
                setting = "sidebar_section_font_size",
                value = size,
                used,
                "a saved sidebar section font size is out of range"
            );
        }
    }
    settings
}

impl AppHost {
    /// Draws the views in the catalog locale that best matches `langs`, most wanted first, unless
    /// the user picked one in Settings.
    pub fn set_languages(&mut self, langs: &[String]) {
        self.system_languages = langs.to_vec();
        self.apply_settings();
        // Names the projection builds follow the locale only when it runs again.
        self.view.sync_from_app_state(&self.app_state);
    }

    /// Copies the settings into the view. The labels the projection builds follow with it.
    pub(super) fn apply_settings(&mut self) {
        self.view.shared.default_download_dir = zplatform::default_downloads_dir()
            .ok()
            .and_then(|p| p.to_str().map(str::to_owned));
        self.view.shared.download_dir_unavailable = self
            .settings
            .prefs
            .download_dir
            .as_deref()
            .is_some_and(|raw| {
                let p = std::path::Path::new(raw);
                !p.is_absolute() || !p.is_dir()
            });
        self.view
            .apply_preferences(&self.settings.prefs, &self.system_languages);
    }

    /// Returns the effective download directory, falling back to the OS Downloads folder.
    pub(crate) fn download_dir(&self) -> Result<std::path::PathBuf, zplatform::PlatformError> {
        zplatform::resolve_download_dir(self.settings.prefs.download_dir.as_deref())
    }

    /// Applies settings changes drained from the view and saves them.
    pub(super) fn apply_settings_changes(&mut self, changes: &[SettingsChange]) -> bool {
        if changes.is_empty() {
            return false;
        }
        let before = self.settings.clone();
        for change in changes {
            change.apply_to(&mut self.settings.prefs);
        }
        self.apply_settings();
        // A scripted scene leaves the user's files alone.
        if self.settings != before
            && !self.offline_scene
            && let Some(data_dir) = self.vault.data_dir()
            && let Err(err) = self.settings.save(data_dir)
        {
            tracing::warn!(error = %err, "could not save the settings");
        }
        true
    }

    /// Saves what the settings record by themselves, and nothing the user chose.
    pub(super) fn save_records(&self) {
        if !self.offline_scene
            && let Some(data_dir) = self.vault.data_dir()
            && let Err(err) = self.settings.save_records(data_dir)
        {
            tracing::warn!(error = %err, "could not save the last place and update check");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Arc;

    use zplatform::MemorySecretStore;
    use zstore::StoreError;
    use zui::{HostIntent, SettingsChange};

    use super::*;

    fn host(data_dir: &Path) -> AppHost {
        AppHost::new_offline(data_dir.to_path_buf(), Arc::new(MemorySecretStore::new()))
    }

    fn change(host: &mut AppHost, change: SettingsChange) {
        host.view.push_intent(HostIntent::Settings(change));
        assert!(host.poll_once(), "drawn again");
    }

    fn french() -> [String; 1] {
        ["fr-FR".to_owned()]
    }

    #[test]
    fn changes_are_saved_and_loaded_at_the_next_start() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let mut first = host(dir.path());
        assert!(!first.view.shared.prefs.notifications_muted);
        assert!(!dir.path().join(AppSettings::FILE_NAME).exists());
        change(&mut first, SettingsChange::NotificationsMuted(true));
        change(&mut first, SettingsChange::Locale(Some("es".to_owned())));
        change(&mut first, SettingsChange::SidebarWidth(Some(311)));
        change(&mut first, SettingsChange::DmListWidth(Some(205)));
        change(&mut first, SettingsChange::FontSize(Some(115)));
        change(&mut first, SettingsChange::SidebarSectionFontSize(Some(15)));
        change(
            &mut first,
            SettingsChange::FontFamily(Some("DejaVu Sans".to_owned())),
        );
        change(&mut first, SettingsChange::EditEnterAddsLine(true));
        change(
            &mut first,
            SettingsChange::ThemeMode(zmodel::ThemeMode::Light),
        );
        change(
            &mut first,
            SettingsChange::ThemePreset(zmodel::ThemePreset::Ocean),
        );
        change(
            &mut first,
            SettingsChange::Background(zmodel::BackgroundStyle::Mesh),
        );
        change(
            &mut first,
            SettingsChange::BackgroundStrength(zmodel::BackgroundStrength::Vivid),
        );
        change(
            &mut first,
            SettingsChange::DownloadDir(Some("/tmp/piluz-dl".to_owned())),
        );
        change(
            &mut first,
            SettingsChange::ChannelIndicatorStyle(zmodel::ChannelIndicatorStyle::ColoredName),
        );
        let acct_id = zmodel::AccountId("acct-1".to_owned());
        let preset_avatar = zmodel::PresetAvatar {
            character: zmodel::AvatarCharacter::Astronaut,
            color: zmodel::AvatarColor::Ocean,
            shape: zmodel::AvatarShape::RoundedSquare,
        };
        change(
            &mut first,
            SettingsChange::ChannelEmoji {
                account_id: acct_id.clone(),
                channel_id: zmodel::ChannelId(7),
                emoji: Some("🚀".to_owned()),
            },
        );
        change(
            &mut first,
            SettingsChange::ChannelMarker {
                account_id: acct_id.clone(),
                channel_id: zmodel::ChannelId(8),
                marker: zmodel::ChannelMarker::Diamond,
            },
        );
        change(
            &mut first,
            SettingsChange::DefaultAvatar {
                account_id: acct_id.clone(),
                preset: Some(preset_avatar),
            },
        );
        assert_eq!(
            AppSettings::load(dir.path())?,
            AppSettings {
                prefs: UserPreferences {
                    notifications_muted: true,
                    locale: Some("es".to_owned()),
                    sidebar_width: Some(311),
                    dm_list_width: Some(205),
                    font_size_percent: Some(115),
                    sidebar_section_font_size: Some(15),
                    font_family: Some("DejaVu Sans".to_owned()),
                    edit_enter_adds_line: true,
                    theme_mode: zmodel::ThemeMode::Light,
                    theme_preset: zmodel::ThemePreset::Ocean,
                    background: zmodel::BackgroundStyle::Mesh,
                    background_strength: zmodel::BackgroundStrength::Vivid,
                    download_dir: Some("/tmp/piluz-dl".to_owned()),
                    channel_indicator_style: zmodel::ChannelIndicatorStyle::ColoredName,
                    channel_emojis: std::collections::BTreeMap::from([(
                        "acct-1:7".to_owned(),
                        "🚀".to_owned()
                    )]),
                    channel_markers: std::collections::BTreeMap::from([(
                        "acct-1:8".to_owned(),
                        zmodel::ChannelMarker::Diamond,
                    )]),
                    default_avatars: std::collections::BTreeMap::from([(
                        "acct-1".to_owned(),
                        preset_avatar,
                    )]),
                    ..UserPreferences::default()
                },
                ..AppSettings::default()
            }
        );
        drop(first);

        let mut second = host(dir.path());
        assert_eq!(
            second.view.shared.prefs,
            UserPreferences {
                notifications_muted: true,
                locale: Some("es".to_owned()),
                sidebar_width: Some(311),
                dm_list_width: Some(205),
                font_size_percent: Some(115),
                sidebar_section_font_size: Some(15),
                font_family: Some("DejaVu Sans".to_owned()),
                edit_enter_adds_line: true,
                theme_mode: zmodel::ThemeMode::Light,
                theme_preset: zmodel::ThemePreset::Ocean,
                background: zmodel::BackgroundStyle::Mesh,
                background_strength: zmodel::BackgroundStrength::Vivid,
                download_dir: Some("/tmp/piluz-dl".to_owned()),
                channel_indicator_style: zmodel::ChannelIndicatorStyle::ColoredName,
                channel_emojis: std::collections::BTreeMap::from([(
                    "acct-1:7".to_owned(),
                    "🚀".to_owned()
                )]),
                channel_markers: std::collections::BTreeMap::from([(
                    "acct-1:8".to_owned(),
                    zmodel::ChannelMarker::Diamond,
                )]),
                default_avatars: std::collections::BTreeMap::from([(
                    "acct-1".to_owned(),
                    preset_avatar,
                )]),
                ..UserPreferences::default()
            }
        );
        assert_eq!(second.view.effective_locale(), "es");
        second.set_languages(&french());
        assert_eq!(
            second.view.effective_locale(),
            "es",
            "the user's choice wins"
        );

        // Secondary Organization windows inherit every preference, including font size and family.
        let mut secondary = second.view.for_new_window();
        assert_eq!(secondary.shared.prefs, second.view.shared.prefs);
        change(
            &mut second,
            SettingsChange::FontFamily(Some("Noto Sans".to_owned())),
        );
        change(&mut second, SettingsChange::FontSize(Some(125)));
        secondary.adopt_shared(&second.view);
        assert_eq!(secondary.shared.prefs, second.view.shared.prefs);
        assert!(
            secondary.take_frame_commands().font_families.is_some(),
            "secondary window queues font family update when adopted"
        );

        // Back to the default width leaves nothing in the file.
        change(&mut second, SettingsChange::SidebarWidth(None));
        change(
            &mut second,
            SettingsChange::ChannelEmoji {
                account_id: acct_id.clone(),
                channel_id: zmodel::ChannelId(7),
                emoji: None,
            },
        );
        change(
            &mut second,
            SettingsChange::ChannelMarker {
                account_id: acct_id.clone(),
                channel_id: zmodel::ChannelId(8),
                marker: zmodel::ChannelMarker::Default,
            },
        );
        change(
            &mut second,
            SettingsChange::DefaultAvatar {
                account_id: acct_id,
                preset: None,
            },
        );
        let json = fs::read_to_string(dir.path().join(AppSettings::FILE_NAME))?;
        assert!(
            !json.contains("sidebar_width")
                && !json.contains("channel_emojis")
                && !json.contains("channel_markers")
                && !json.contains("default_avatars")
                && json.contains("dm_list_width")
        );
        Ok(())
    }

    #[test]
    fn removing_an_account_clears_its_channel_emojis_and_markers() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let mut h = host(dir.path());
        let a1 = zmodel::AccountId("acct-1".to_owned());
        let a2 = zmodel::AccountId("acct-2".to_owned());
        h.app_state.accounts.push(zmodel::AccountState::new(
            a1.clone(),
            "https://one.example.test",
        ));
        h.app_state.accounts.push(zmodel::AccountState::new(
            a2.clone(),
            "https://two.example.test",
        ));
        change(
            &mut h,
            SettingsChange::ChannelEmoji {
                account_id: a1.clone(),
                channel_id: zmodel::ChannelId(3),
                emoji: Some("🏠".to_owned()),
            },
        );
        change(
            &mut h,
            SettingsChange::ChannelEmoji {
                account_id: a2.clone(),
                channel_id: zmodel::ChannelId(9),
                emoji: Some("🚀".to_owned()),
            },
        );
        for (account_id, marker) in [
            (&a1, zmodel::ChannelMarker::Hash),
            (&a2, zmodel::ChannelMarker::None),
        ] {
            change(
                &mut h,
                SettingsChange::ChannelMarker {
                    account_id: account_id.clone(),
                    channel_id: zmodel::ChannelId(5),
                    marker,
                },
            );
        }
        h.remove_account_from_main(a1);
        let loaded = AppSettings::load(dir.path())?;
        assert_eq!(
            loaded.prefs.channel_markers,
            std::collections::BTreeMap::from([(
                "acct-2:5".to_owned(),
                zmodel::ChannelMarker::None
            )])
        );
        assert_eq!(
            loaded.prefs.channel_emojis,
            std::collections::BTreeMap::from([("acct-2:9".to_owned(), "🚀".to_owned())])
        );
        assert_eq!(h.view.shared.prefs, loaded.prefs);
        Ok(())
    }

    #[test]
    fn removing_an_account_clears_its_default_avatar() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let mut h = host(dir.path());
        let a1 = zmodel::AccountId("acct-1".to_owned());
        let a2 = zmodel::AccountId("acct-2".to_owned());
        h.app_state.accounts.push(zmodel::AccountState::new(
            a1.clone(),
            "https://one.example.test",
        ));
        h.app_state.accounts.push(zmodel::AccountState::new(
            a2.clone(),
            "https://two.example.test",
        ));
        let cat = zmodel::PresetAvatar {
            character: zmodel::AvatarCharacter::Cat,
            color: zmodel::AvatarColor::Berry,
            shape: zmodel::AvatarShape::Circle,
        };
        let owl = zmodel::PresetAvatar {
            character: zmodel::AvatarCharacter::Owl,
            color: zmodel::AvatarColor::Forest,
            shape: zmodel::AvatarShape::RoundedSquare,
        };
        change(
            &mut h,
            SettingsChange::DefaultAvatar {
                account_id: a1.clone(),
                preset: Some(cat),
            },
        );
        change(
            &mut h,
            SettingsChange::DefaultAvatar {
                account_id: a2.clone(),
                preset: Some(owl),
            },
        );
        h.remove_account_from_main(a1);
        let loaded = AppSettings::load(dir.path())?;
        assert_eq!(
            loaded.prefs.default_avatars,
            std::collections::BTreeMap::from([("acct-2".to_owned(), owl)])
        );
        assert_eq!(
            h.view.shared.prefs.default_avatars,
            loaded.prefs.default_avatars
        );
        Ok(())
    }

    #[test]
    fn the_language_follows_the_choice_and_then_the_system_again() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let mut host = host(dir.path());
        host.set_languages(&french());
        assert_eq!(host.view.effective_locale(), "fr");
        change(&mut host, SettingsChange::Locale(Some("pt".to_owned())));
        assert_eq!(host.view.effective_locale(), "pt");
        change(&mut host, SettingsChange::Locale(None));
        assert_eq!(host.view.effective_locale(), "fr");
        assert_eq!(AppSettings::load(dir.path())?.prefs.locale, None);
        Ok(())
    }

    #[test]
    fn a_broken_file_gives_the_defaults_and_the_next_change_replaces_it() -> Result<(), StoreError>
    {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join(AppSettings::FILE_NAME);
        fs::write(&file, "{ not json")?;
        let mut broken = host(dir.path());
        assert_eq!(broken.settings, AppSettings::default());
        assert!(broken.view.login.open, "the app started");
        assert_eq!(fs::read_to_string(&file)?, "{ not json", "left as it was");
        change(&mut broken, SettingsChange::NotificationsMuted(true));
        assert!(AppSettings::load(dir.path())?.prefs.notifications_muted);
        drop(broken);

        // A directory in its place can be neither read nor replaced.
        fs::remove_file(&file)?;
        fs::create_dir(&file)?;
        let mut blocked = host(dir.path());
        assert_eq!(blocked.settings, AppSettings::default());
        change(&mut blocked, SettingsChange::NotificationsMuted(true));
        assert!(
            blocked.view.shared.prefs.notifications_muted,
            "kept until the app quits"
        );
        drop(blocked);

        fs::remove_dir(&file)?;
        fs::write(&file, r#"{"notifications_muted": true, "locale": "tlh"}"#)?;
        let mut later = host(dir.path());
        assert!(later.view.shared.prefs.notifications_muted);
        assert_eq!(later.view.shared.prefs.locale, None);
        later.set_languages(&french());
        assert_eq!(later.view.effective_locale(), "fr");
        Ok(())
    }

    #[test]
    fn a_language_no_longer_offered_is_logged_and_the_other_settings_stay()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        for (saved, kept) in [
            ("en", true),
            ("es", true),
            ("it", true),
            ("pt", true),
            ("ar", false),
            ("de", false),
            ("nb", false),
        ] {
            fs::write(
                dir.path().join(AppSettings::FILE_NAME),
                format!(r#"{{"notifications_muted": true, "locale": "{saved}"}}"#),
            )?;
            let log = dir.path().join("log");
            let subscriber = zplatform::logging::build_redacting_subscriber(
                fs::File::create(&log)?,
                tracing::level_filters::LevelFilter::WARN,
            );
            let settings = tracing::subscriber::with_default(subscriber, || load(dir.path()));
            assert!(settings.prefs.notifications_muted);
            assert_eq!(settings.prefs.locale.as_deref(), kept.then_some(saved));
            let log = fs::read_to_string(log)?;
            assert_eq!(log.lines().count(), usize::from(!kept), "{log}");
            let warned =
                format!("setting=\"locale\" value=\"{saved}\" used=\"the system's language\"");
            assert_eq!(log.contains(&warned), !kept, "{log}");
        }
        Ok(())
    }

    #[test]
    fn an_unusable_width_is_logged_and_the_other_settings_stay()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let load_logged =
            |sidebar: &str, dm_list: &str| -> std::io::Result<(AppSettings, String)> {
                fs::write(
                    dir.path().join(AppSettings::FILE_NAME),
                    format!(
                        r#"{{"notifications_muted": true, "locale": "es",
                        "sidebar_width": {sidebar}, "dm_list_width": {dm_list}}}"#
                    ),
                )?;
                let log = dir.path().join("log");
                let subscriber = zplatform::logging::build_redacting_subscriber(
                    fs::File::create(&log)?,
                    tracing::level_filters::LevelFilter::WARN,
                );
                let settings = tracing::subscriber::with_default(subscriber, || load(dir.path()));
                assert!(settings.prefs.notifications_muted);
                assert_eq!(settings.prefs.locale.as_deref(), Some("es"));
                Ok((settings, fs::read_to_string(log)?))
            };

        let (settings, log) = load_logged("180", "480")?;
        assert_eq!(
            (settings.prefs.sidebar_width, settings.prefs.dm_list_width),
            (Some(180), Some(480))
        );
        assert_eq!(log, "");

        for (sidebar, dm_list, warned) in [
            ("179", "480", "setting=\"sidebar_width\" value=179 used=180"),
            ("180", "179", "setting=\"dm_list_width\" value=179 used=180"),
            ("481", "480", "setting=\"sidebar_width\" value=481 used=480"),
            ("180", "481", "setting=\"dm_list_width\" value=481 used=480"),
        ] {
            let (settings, log) = load_logged(sidebar, dm_list)?;
            assert_eq!(settings.prefs.sidebar_width, sidebar.parse().ok());
            assert_eq!(settings.prefs.dm_list_width, dm_list.parse().ok());
            assert_eq!(log.lines().count(), 1, "{log}");
            assert!(log.contains(warned), "{log}");
        }

        for invalid in ["300.5", "-1", "\"300\"", "70000"] {
            let (settings, log) = load_logged(invalid, "205")?;
            assert_eq!(
                (settings.prefs.sidebar_width, settings.prefs.dm_list_width),
                (None, Some(205))
            );
            assert_eq!(log.lines().count(), 1, "{log}");
            let warned =
                format!("setting=\"sidebar_width\" value={invalid} used=\"default width\"");
            assert!(log.contains(&warned), "{log}");
        }
        Ok(())
    }

    #[test]
    fn an_invalid_compact_topic_name_width_is_logged_as_out_of_range()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        fs::write(
            dir.path().join(AppSettings::FILE_NAME),
            r#"{"compact_topic_name_width": 40}"#,
        )?;
        let log = dir.path().join("log");
        let subscriber = zplatform::logging::build_redacting_subscriber(
            fs::File::create(&log)?,
            tracing::level_filters::LevelFilter::WARN,
        );
        let settings = tracing::subscriber::with_default(subscriber, || load(dir.path()));
        assert_eq!(settings.prefs.compact_topic_name_width, Some(40));
        let log = fs::read_to_string(log)?;
        assert!(
            log.contains("setting=\"compact_topic_name_width\" value=40 used=80"),
            "{log}"
        );
        Ok(())
    }

    #[test]
    fn an_invalid_edit_box_setting_is_logged_and_the_others_stay()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        fs::write(
            dir.path().join(AppSettings::FILE_NAME),
            r#"{"edit_enter_adds_line": 1, "sidebar_width": 311}"#,
        )?;
        let log = dir.path().join("log");
        let subscriber = zplatform::logging::build_redacting_subscriber(
            fs::File::create(&log)?,
            tracing::level_filters::LevelFilter::WARN,
        );
        let settings = tracing::subscriber::with_default(subscriber, || load(dir.path()));
        assert!(!settings.prefs.edit_enter_adds_line);
        assert_eq!(settings.prefs.sidebar_width, Some(311));
        let log = fs::read_to_string(log)?;
        assert_eq!(log.lines().count(), 1, "{log}");
        assert!(
            log.contains("setting=\"edit_enter_adds_line\" value=1 used=\"false\""),
            "{log}"
        );
        Ok(())
    }

    #[test]
    fn download_dir_resolves_configured_or_falls_back_to_os_default()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let custom = dir.path().join("custom-downloads");
        fs::create_dir(&custom)?;
        let custom_str = custom.to_string_lossy().into_owned();

        let mut h = host(dir.path());
        let os_default = zplatform::default_downloads_dir()?;
        assert_eq!(h.download_dir()?, os_default);
        assert!(!h.view.shared.download_dir_unavailable);

        change(&mut h, SettingsChange::DownloadDir(Some(custom_str)));
        assert_eq!(h.download_dir()?, custom);
        assert!(!h.view.shared.download_dir_unavailable);

        change(
            &mut h,
            SettingsChange::DownloadDir(Some(dir.path().join("missing").to_string_lossy().into())),
        );
        assert_eq!(h.download_dir()?, os_default);
        assert!(h.view.shared.download_dir_unavailable);

        change(&mut h, SettingsChange::DownloadDir(None));
        assert_eq!(h.download_dir()?, os_default);
        assert!(!h.view.shared.download_dir_unavailable);
        Ok(())
    }
}
