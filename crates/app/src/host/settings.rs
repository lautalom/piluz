//! Applying and saving `settings.json`, and the language of the views.

use std::path::Path;

use zstore::{AppSettings, UpdateFrequency, UpdateMode};
use zui::SettingsChange;

use super::AppHost;

/// The saved settings, or the defaults when they cannot be read. The app starts either way.
pub(super) fn load(data_dir: &Path) -> AppSettings {
    let mut settings = AppSettings::load(data_dir).unwrap_or_else(|err| {
        tracing::warn!(error = %err, "could not read the settings, using the defaults");
        AppSettings::default()
    });
    // A later version can have languages that this one does not.
    if let Some(value) = settings.locale.take_if(|id| !zui::offers_language(id)) {
        tracing::warn!(
            setting = "locale",
            value,
            used = "the system's language",
            "the saved language is not one of this version's"
        );
    }
    for (setting, width) in [
        ("sidebar_width", settings.sidebar_width),
        ("dm_list_width", settings.dm_list_width),
    ] {
        let Some(value) = width else { continue };
        let used = f32::from(value).clamp(zui::PANE_MIN_WIDTH, zui::PANE_MAX_WIDTH);
        if used != f32::from(value) {
            tracing::warn!(setting, value, used, "a saved pane width is out of range");
        }
    }
    if let Some(pct) = settings.font_size_percent {
        let used = pct.clamp(zui::FONT_SIZE_MIN, zui::FONT_SIZE_MAX);
        if used != pct {
            tracing::warn!(
                setting = "font_size_percent",
                value = pct,
                used,
                "a saved font size is out of range"
            );
        }
    }
    settings
}

fn shown(frequency: UpdateFrequency) -> zui::UpdateFrequency {
    match frequency {
        UpdateFrequency::OneDay => zui::UpdateFrequency::OneDay,
        UpdateFrequency::ThreeDays => zui::UpdateFrequency::ThreeDays,
        UpdateFrequency::SevenDays => zui::UpdateFrequency::SevenDays,
    }
}

fn saved(frequency: zui::UpdateFrequency) -> UpdateFrequency {
    match frequency {
        zui::UpdateFrequency::OneDay => UpdateFrequency::OneDay,
        zui::UpdateFrequency::ThreeDays => UpdateFrequency::ThreeDays,
        zui::UpdateFrequency::SevenDays => UpdateFrequency::SevenDays,
    }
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
        self.view.notifications_muted = self.settings.notifications_muted;
        self.view.automatic_updates = self.settings.update_mode == UpdateMode::Automatic;
        self.view.update_frequency = shown(self.settings.update_frequency);
        self.view.locale_choice.clone_from(&self.settings.locale);
        self.view.sidebar_width = self.settings.sidebar_width;
        self.view.dm_list_width = self.settings.dm_list_width;
        self.view.font_size_percent = self.settings.font_size_percent;
        self.view.set_font_family(self.settings.font_family.clone());
        self.view.edit_enter_adds_line = self.settings.edit_enter_adds_line;
        match &self.settings.locale {
            Some(locale) => self.view.set_locale(locale),
            None => self.view.set_locale_from_languages(&self.system_languages),
        }
    }

    /// Applies what the user changed in Settings, the sidebar's header, or by dragging a pane's
    /// edge, and saves it. Returns whether there
    /// was anything, so that the caller projects the view again.
    pub(super) fn drain_settings(&mut self) -> bool {
        let changes = std::mem::take(&mut self.view.pending_settings);
        if changes.is_empty() {
            return false;
        }
        let before = self.settings.clone();
        for change in changes {
            match change {
                SettingsChange::NotificationsMuted(muted) => {
                    self.settings.notifications_muted = muted;
                }
                SettingsChange::Locale(locale) => self.settings.locale = locale,
                SettingsChange::SidebarWidth(width) => self.settings.sidebar_width = width,
                SettingsChange::DmListWidth(width) => self.settings.dm_list_width = width,
                SettingsChange::FontSize(pct) => self.settings.font_size_percent = pct,
                SettingsChange::FontFamily(family) => self.settings.font_family = family,
                SettingsChange::EditEnterAddsLine(adds_line) => {
                    self.settings.edit_enter_adds_line = adds_line;
                }
                SettingsChange::AutomaticUpdates(automatic) => {
                    self.settings.update_mode = if automatic {
                        UpdateMode::Automatic
                    } else {
                        UpdateMode::Manual
                    };
                }
                SettingsChange::UpdateFrequency(frequency) => {
                    self.settings.update_frequency = saved(frequency);
                }
            }
        }
        self.apply_settings();
        // A scripted scene leaves the user's files alone.
        if self.settings != before
            && !self.offline_scene
            && let Some(data_dir) = &self.data_dir
            && let Err(err) = self.settings.save(data_dir)
        {
            tracing::warn!(error = %err, "could not save the settings");
        }
        true
    }

    /// Saves what the settings record by themselves, and nothing the user chose.
    pub(super) fn save_records(&self) {
        if !self.offline_scene
            && let Some(data_dir) = &self.data_dir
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

    use super::*;

    fn host(data_dir: &Path) -> AppHost {
        AppHost::new_offline(data_dir.to_path_buf(), Arc::new(MemorySecretStore::new()))
    }

    fn change(host: &mut AppHost, change: SettingsChange) {
        host.view.pending_settings.push(change);
        assert!(host.poll_once(), "drawn again");
    }

    fn french() -> [String; 1] {
        ["fr-FR".to_owned()]
    }

    #[test]
    fn changes_are_saved_and_loaded_at_the_next_start() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let mut first = host(dir.path());
        assert!(!first.view.notifications_muted);
        assert!(!dir.path().join(AppSettings::FILE_NAME).exists());
        change(&mut first, SettingsChange::NotificationsMuted(true));
        change(&mut first, SettingsChange::Locale(Some("es".to_owned())));
        change(&mut first, SettingsChange::SidebarWidth(Some(311)));
        change(&mut first, SettingsChange::DmListWidth(Some(205)));
        change(&mut first, SettingsChange::FontSize(Some(115)));
        change(
            &mut first,
            SettingsChange::FontFamily(Some("DejaVu Sans".to_owned())),
        );
        change(&mut first, SettingsChange::EditEnterAddsLine(true));
        assert_eq!(
            AppSettings::load(dir.path())?,
            AppSettings {
                notifications_muted: true,
                locale: Some("es".to_owned()),
                sidebar_width: Some(311),
                dm_list_width: Some(205),
                font_size_percent: Some(115),
                font_family: Some("DejaVu Sans".to_owned()),
                edit_enter_adds_line: true,
                ..AppSettings::default()
            }
        );
        drop(first);

        let mut second = host(dir.path());
        assert!(second.view.notifications_muted);
        assert_eq!(second.view.locale_choice.as_deref(), Some("es"));
        assert_eq!(second.view.effective_locale(), "es");
        second.set_languages(&french());
        assert_eq!(
            second.view.effective_locale(),
            "es",
            "the user's choice wins"
        );
        assert_eq!(second.view.sidebar_width, Some(311));
        assert_eq!(second.view.dm_list_width, Some(205));
        assert!(second.view.edit_enter_adds_line);

        // Back to the default width leaves nothing in the file.
        change(&mut second, SettingsChange::SidebarWidth(None));
        let json = fs::read_to_string(dir.path().join(AppSettings::FILE_NAME))?;
        assert!(!json.contains("sidebar_width") && json.contains("dm_list_width"));
        Ok(())
    }

    #[test]
    fn the_language_follows_the_choice_and_then_the_system_again() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let mut host = host(dir.path());
        host.set_languages(&french());
        assert_eq!(host.view.effective_locale(), "fr");
        change(&mut host, SettingsChange::Locale(Some("ar".to_owned())));
        assert_eq!(host.view.effective_locale(), "ar");
        assert!(host.view.is_rtl());
        change(&mut host, SettingsChange::Locale(None));
        assert_eq!(host.view.effective_locale(), "fr");
        assert_eq!(AppSettings::load(dir.path())?.locale, None);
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
        assert!(AppSettings::load(dir.path())?.notifications_muted);
        drop(broken);

        // A directory in its place can be neither read nor replaced.
        fs::remove_file(&file)?;
        fs::create_dir(&file)?;
        let mut blocked = host(dir.path());
        assert_eq!(blocked.settings, AppSettings::default());
        change(&mut blocked, SettingsChange::NotificationsMuted(true));
        assert!(blocked.view.notifications_muted, "kept until the app quits");
        drop(blocked);

        fs::remove_dir(&file)?;
        fs::write(&file, r#"{"notifications_muted": true, "locale": "tlh"}"#)?;
        let mut later = host(dir.path());
        assert!(later.view.notifications_muted);
        assert_eq!(later.view.locale_choice, None);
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
            ("he", true),
            ("ar", true),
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
            assert!(settings.notifications_muted);
            assert_eq!(settings.locale.as_deref(), kept.then_some(saved));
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
                assert!(settings.notifications_muted);
                assert_eq!(settings.locale.as_deref(), Some("es"));
                Ok((settings, fs::read_to_string(log)?))
            };

        let (settings, log) = load_logged("180", "480")?;
        assert_eq!(
            (settings.sidebar_width, settings.dm_list_width),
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
            assert_eq!(settings.sidebar_width, sidebar.parse().ok());
            assert_eq!(settings.dm_list_width, dm_list.parse().ok());
            assert_eq!(log.lines().count(), 1, "{log}");
            assert!(log.contains(warned), "{log}");
        }

        for invalid in ["300.5", "-1", "\"300\"", "70000"] {
            let (settings, log) = load_logged(invalid, "205")?;
            assert_eq!(
                (settings.sidebar_width, settings.dm_list_width),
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
        assert!(!settings.edit_enter_adds_line);
        assert_eq!(settings.sidebar_width, Some(311));
        let log = fs::read_to_string(log)?;
        assert_eq!(log.lines().count(), 1, "{log}");
        assert!(
            log.contains("setting=\"edit_enter_adds_line\" value=1 used=\"false\""),
            "{log}"
        );
        Ok(())
    }
}
