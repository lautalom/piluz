//! Custom window background image: reading, validating, saving into `<data_dir>/background.img`,
//! and handing bytes to [`crate::media::MediaPipeline`] for asynchronous decoding.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use zmodel::BackgroundStyle;
use zui::SettingsChange;

use super::{AppHost, HostEvent, ReadError, read_capped, send_event};

/// Stored copy of the user's chosen background image inside `<data_dir>`.
pub(super) const BACKGROUND_FILE: &str = "background.img";

/// Largest image file accepted as a custom window background (16 MiB).
const MAX_BACKGROUND_BYTES: u64 = 16 * 1024 * 1024;

/// Why a custom background image could not be loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BackgroundReadError {
    Unreadable,
    TooLarge,
    Unsupported,
}

impl BackgroundReadError {
    pub(super) fn message(self) -> &'static str {
        match self {
            Self::Unreadable => "Could not read the selected image.",
            Self::TooLarge => "Image is too large (16 MiB maximum).",
            Self::Unsupported => "Unsupported image format (use PNG, JPEG, GIF, or WebP).",
        }
    }
}

/// Checks whether `bytes` start with a supported image header (PNG, JPEG, GIF, or WebP).
fn is_supported_image(bytes: &[u8]) -> bool {
    matches!(
        bytes,
        [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..]
            | [0xff, 0xd8, 0xff, ..]
            | [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..]
            | [
                b'R',
                b'I',
                b'F',
                b'F',
                _,
                _,
                _,
                _,
                b'W',
                b'E',
                b'B',
                b'P',
                ..,
            ]
    )
}

fn read_background(path: &Path) -> Result<Vec<u8>, BackgroundReadError> {
    let bytes = read_capped(path, MAX_BACKGROUND_BYTES).map_err(|err| match err {
        ReadError::NotRegular | ReadError::Unreadable => BackgroundReadError::Unreadable,
        ReadError::TooLarge => BackgroundReadError::TooLarge,
        ReadError::Empty => BackgroundReadError::Unsupported,
    })?;
    if !is_supported_image(&bytes) {
        return Err(BackgroundReadError::Unsupported);
    }
    Ok(bytes)
}

fn write_background_file(data_dir: &Path, bytes: &[u8]) -> std::io::Result<()> {
    fs::create_dir_all(data_dir)?;
    let target = data_dir.join(BACKGROUND_FILE);
    let tmp = data_dir.join(format!("{BACKGROUND_FILE}.tmp"));
    let mut file = open_owner_only(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, &target)?;
    Ok(())
}

#[cfg(unix)]
fn open_owner_only(path: &Path) -> std::io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn open_owner_only(path: &Path) -> std::io::Result<fs::File> {
    fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
}

impl AppHost {
    /// Loads `<data_dir>/background.img` off the UI thread at startup when a custom background is
    /// configured (or available to re-enable).
    pub(super) fn load_saved_background(&self) {
        if self.offline_scene {
            return;
        }
        let Some(data_dir) = self.vault.data_dir() else {
            return;
        };
        let path = data_dir.join(BACKGROUND_FILE);
        if !path.is_file() {
            return;
        }
        let Some(runtime) = &self.runtime else {
            return;
        };
        let events = self.events_tx.clone();
        let waker = self.waker.clone();
        runtime.spawn_blocking(move || {
            let result = read_background(&path);
            send_event(&events, &waker, HostEvent::SavedBackgroundRead(result));
        });
    }

    /// Reads the user-picked background image at `path`. Runs on the blocking runtime pool when
    /// available, or synchronously in offline tests.
    pub(super) fn handle_set_background_image(&mut self, path: PathBuf) -> bool {
        self.view.set_background_error(None);
        if let Some(runtime) = &self.runtime {
            let events = self.events_tx.clone();
            let waker = self.waker.clone();
            runtime.spawn_blocking(move || {
                let result = read_background(&path);
                send_event(&events, &waker, HostEvent::BackgroundRead(result));
            });
            return true;
        }
        let result = read_background(&path);
        self.on_background_read(result, true)
    }

    /// Applies a background image read off the UI thread.
    pub(super) fn on_background_read(
        &mut self,
        result: Result<Vec<u8>, BackgroundReadError>,
        from_picker: bool,
    ) -> bool {
        match result {
            Ok(bytes) => {
                if from_picker
                    && !self.offline_scene
                    && let Some(data_dir) = self.vault.data_dir()
                    && let Err(err) = write_background_file(data_dir, &bytes)
                {
                    tracing::warn!(error = %err.kind(), "could not save custom background image");
                }
                self.media.decode_background(bytes);
                if from_picker {
                    self.apply_settings_changes(&[SettingsChange::Background(
                        BackgroundStyle::Custom,
                    )]);
                }
                self.share_with_windows();
                true
            }
            Err(err) => {
                tracing::info!(?err, "custom background image rejected");
                if from_picker {
                    self.view
                        .set_background_error(Some(err.message().to_owned()));
                    self.share_with_windows();
                    true
                } else {
                    false
                }
            }
        }
    }

    /// Removes the custom background image from disk and memory.
    pub(super) fn handle_clear_background_image(&mut self) -> bool {
        if !self.offline_scene
            && let Some(data_dir) = self.vault.data_dir()
        {
            let path = data_dir.join(BACKGROUND_FILE);
            if let Err(err) = fs::remove_file(&path)
                && err.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!(error = %err.kind(), "could not remove custom background image");
            }
        }
        self.media.clear_background();
        self.view.set_custom_background(None);
        self.view.set_background_error(None);
        if self.settings.prefs.background == BackgroundStyle::Custom {
            self.apply_settings_changes(&[SettingsChange::Background(BackgroundStyle::None)]);
        }
        self.share_with_windows();
        true
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Arc;

    use zplatform::MemorySecretStore;
    use zstore::AppSettings;
    use zui::HostIntent;

    use super::*;

    fn valid_png() -> Vec<u8> {
        vec![
            0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', 0, 0, 0, 0,
        ]
    }

    #[test]
    fn setting_and_clearing_custom_background_updates_disk_and_prefs()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let data_dir = dir.path().join("data");
        let img = dir.path().join("wallpaper.png");
        fs::write(&img, valid_png())?;

        let mut host = AppHost::new_offline(data_dir.clone(), Arc::new(MemorySecretStore::new()));
        host.view.push_intent(HostIntent::SetBackgroundImage(img));
        assert!(host.poll_once());

        assert_eq!(host.view.shared.prefs.background, BackgroundStyle::Custom);
        assert_eq!(host.view.shared.background_error, None);
        assert!(data_dir.join(BACKGROUND_FILE).is_file());
        assert_eq!(
            AppSettings::load(&data_dir)?.prefs.background,
            BackgroundStyle::Custom
        );

        host.view.push_intent(HostIntent::ClearBackgroundImage);
        assert!(host.poll_once());

        assert_eq!(host.view.shared.prefs.background, BackgroundStyle::None);
        assert!(!data_dir.join(BACKGROUND_FILE).exists());
        assert_eq!(
            AppSettings::load(&data_dir)?.prefs.background,
            BackgroundStyle::None
        );
        Ok(())
    }

    #[test]
    fn unsupported_background_file_reports_error_and_leaves_prefs_unchanged()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let data_dir = dir.path().join("data");
        let bad = dir.path().join("notes.txt");
        fs::write(&bad, b"not an image")?;

        let mut host = AppHost::new_offline(data_dir.clone(), Arc::new(MemorySecretStore::new()));
        host.view.push_intent(HostIntent::SetBackgroundImage(bad));
        assert!(host.poll_once());

        assert_eq!(host.view.shared.prefs.background, BackgroundStyle::None);
        assert!(host.view.shared.background_error.is_some());
        assert!(!data_dir.join(BACKGROUND_FILE).exists());
        Ok(())
    }
}
