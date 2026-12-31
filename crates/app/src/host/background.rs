//! Custom window background image: reading, validating, decoding via
//! [`crate::media::MediaPipeline`], and saving into `<data_dir>/background.img` only after a
//! successful decode.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use rune::Pixels;
use zmodel::{BackgroundError, BackgroundStyle};
use zui::SettingsChange;

use crate::media::BackgroundDecodeOutcome;

use super::avatar::image_extension;
use super::{AppHost, HostEvent, ReadError, read_capped, send_event};

/// Stored copy of the user's chosen background image inside `<data_dir>`.
pub(super) const BACKGROUND_FILE: &str = "background.img";

/// Largest image file accepted as a custom window background (16 MiB).
const MAX_BACKGROUND_BYTES: u64 = 16 * 1024 * 1024;

fn read_background(path: &Path) -> Result<Vec<u8>, BackgroundError> {
    let bytes = read_capped(path, MAX_BACKGROUND_BYTES).map_err(|err| match err {
        ReadError::NotRegular | ReadError::Unreadable => BackgroundError::Unreadable,
        ReadError::TooLarge => BackgroundError::TooLarge,
        ReadError::Empty => BackgroundError::Unsupported,
    })?;
    if image_extension(&bytes).is_none() {
        return Err(BackgroundError::Unsupported);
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
    /// Loads `<data_dir>/background.img` off the UI thread at startup when present.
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
        let generation = self.background_generation;
        let events = self.events_tx.clone();
        let waker = self.waker.clone();
        runtime.spawn_blocking(move || {
            let result = read_background(&path);
            send_event(
                &events,
                &waker,
                HostEvent::BackgroundRead {
                    generation,
                    from_picker: false,
                    result,
                },
            );
        });
    }

    /// Reads the user-picked background image at `path`. Runs on the blocking runtime pool when
    /// available, or synchronously in offline tests.
    pub(super) fn handle_set_background_image(&mut self, path: PathBuf) -> bool {
        self.background_generation = self.background_generation.wrapping_add(1);
        let generation = self.background_generation;
        self.view.set_background_error(None);
        if let Some(runtime) = &self.runtime {
            let events = self.events_tx.clone();
            let waker = self.waker.clone();
            runtime.spawn_blocking(move || {
                let result = read_background(&path);
                send_event(
                    &events,
                    &waker,
                    HostEvent::BackgroundRead {
                        generation,
                        from_picker: true,
                        result,
                    },
                );
            });
            return true;
        }
        let result = read_background(&path);
        self.on_background_read(generation, true, result)
    }

    /// Starts decoding a background image read off the UI thread. Ignores stale reads superseded
    /// by a later pick or removal.
    pub(super) fn on_background_read(
        &mut self,
        generation: u64,
        from_picker: bool,
        result: Result<Vec<u8>, BackgroundError>,
    ) -> bool {
        if generation != self.background_generation {
            return false;
        }
        match result {
            Ok(bytes) => {
                if !self.media.decode_background(generation, from_picker, bytes) && from_picker {
                    self.view
                        .set_background_error(Some(BackgroundError::DecodeFailed));
                    self.share_with_windows();
                    return true;
                }
                false
            }
            Err(err) => {
                tracing::info!(?err, "custom background image rejected");
                if from_picker {
                    self.view.set_background_error(Some(err));
                    self.share_with_windows();
                    true
                } else {
                    false
                }
            }
        }
    }

    /// Handles a completed background decode. Only after a successful decode is a picked image
    /// written to `<data_dir>/background.img` (off the UI thread) and selected in `settings.json`.
    pub(super) fn on_background_decoded(&mut self, outcome: BackgroundDecodeOutcome) -> bool {
        if outcome.generation != self.background_generation {
            return false;
        }
        match outcome.result {
            Ok((pixels, bytes)) => {
                if !outcome.from_picker || self.offline_scene {
                    self.view.set_custom_background(Some(pixels));
                    if outcome.from_picker {
                        self.apply_settings_changes(&[SettingsChange::Background(
                            BackgroundStyle::Custom,
                        )]);
                    }
                    self.share_with_windows();
                    return true;
                }
                let Some(data_dir) = self.vault.data_dir().map(Path::to_path_buf) else {
                    self.view.set_custom_background(Some(pixels));
                    self.apply_settings_changes(&[SettingsChange::Background(
                        BackgroundStyle::Custom,
                    )]);
                    self.share_with_windows();
                    return true;
                };
                if let Some(runtime) = &self.runtime {
                    let generation = outcome.generation;
                    let events = self.events_tx.clone();
                    let waker = self.waker.clone();
                    runtime.spawn_blocking(move || {
                        let result = write_background_file(&data_dir, &bytes);
                        send_event(
                            &events,
                            &waker,
                            HostEvent::BackgroundSaved {
                                generation,
                                pixels,
                                result,
                            },
                        );
                    });
                    return false;
                }
                let result = write_background_file(&data_dir, &bytes);
                self.on_background_saved(outcome.generation, pixels, result)
            }
            Err(()) => {
                tracing::info!("custom background image decode failed");
                if outcome.from_picker {
                    self.view
                        .set_background_error(Some(BackgroundError::DecodeFailed));
                    self.share_with_windows();
                    true
                } else {
                    false
                }
            }
        }
    }

    /// Commits the decoded background image and `BackgroundStyle::Custom` preference once the
    /// off-thread write to `<data_dir>/background.img` finishes.
    pub(super) fn on_background_saved(
        &mut self,
        generation: u64,
        pixels: Pixels,
        result: std::io::Result<()>,
    ) -> bool {
        if generation != self.background_generation {
            return false;
        }
        match result {
            Ok(()) => {
                self.view.set_custom_background(Some(pixels));
                self.apply_settings_changes(&[SettingsChange::Background(BackgroundStyle::Custom)]);
                self.share_with_windows();
                true
            }
            Err(err) => {
                tracing::warn!(error = %err.kind(), "could not save custom background image");
                self.view
                    .set_background_error(Some(BackgroundError::SaveFailed));
                self.share_with_windows();
                true
            }
        }
    }

    /// Cancels any in-flight pick, clears memory/UI state, and removes `<data_dir>/background.img`.
    pub(super) fn handle_clear_background_image(&mut self) -> bool {
        self.background_generation = self.background_generation.wrapping_add(1);
        if !self.offline_scene
            && let Some(data_dir) = self.vault.data_dir().map(Path::to_path_buf)
        {
            let remove = move || {
                let path = data_dir.join(BACKGROUND_FILE);
                if let Err(err) = fs::remove_file(&path)
                    && err.kind() != std::io::ErrorKind::NotFound
                {
                    tracing::warn!(error = %err.kind(), "could not remove custom background image");
                }
            };
            if let Some(runtime) = &self.runtime {
                runtime.spawn_blocking(remove);
            } else {
                remove();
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

    use rune::ImageLimits;
    use zplatform::MemorySecretStore;
    use zstore::AppSettings;
    use zui::HostIntent;

    use crate::media::{DecodedImage, ImageDecoder};

    use super::*;

    struct StubDecoded {
        ready: bool,
        error: Option<String>,
    }

    impl DecodedImage for StubDecoded {
        fn is_ready(&self) -> bool {
            self.ready
        }

        fn error(&self) -> Option<String> {
            self.error.clone()
        }

        fn pixels(&self) -> Pixels {
            Pixels::from_rgba(2, 2, vec![120; 16])
        }

        fn decoded_bytes(&self) -> usize {
            16
        }
    }

    struct StubDecoder {
        succeed: bool,
    }

    impl ImageDecoder for StubDecoder {
        fn load_resized(
            &self,
            _bytes: Vec<u8>,
            _max_pt: [f32; 2],
            _scale: f32,
            _limits: ImageLimits,
        ) -> Box<dyn DecodedImage> {
            Box::new(StubDecoded {
                ready: self.succeed,
                error: (!self.succeed).then(|| "corrupt image".to_owned()),
            })
        }

        fn load_scaled(
            &self,
            _bytes: Vec<u8>,
            _side_pt: f32,
            _scale: f32,
            _limits: ImageLimits,
        ) -> Box<dyn DecodedImage> {
            Box::new(StubDecoded {
                ready: self.succeed,
                error: (!self.succeed).then(|| "corrupt image".to_owned()),
            })
        }
    }

    fn png_header(tag: u8) -> Vec<u8> {
        vec![
            0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', tag, 0, 0, 0,
        ]
    }

    #[test]
    fn setting_and_clearing_custom_background_updates_disk_and_prefs()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let data_dir = dir.path().join("data");
        let img = dir.path().join("wallpaper.png");
        fs::write(&img, png_header(1))?;

        let mut host = AppHost::new_offline(data_dir.clone(), Arc::new(MemorySecretStore::new()));
        host.media
            .set_decoder(Some(Box::new(StubDecoder { succeed: true })));
        host.view.push_intent(HostIntent::SetBackgroundImage(img));
        assert!(host.poll_once());

        assert_eq!(host.view.shared.prefs.background, BackgroundStyle::Custom);
        assert_eq!(host.view.shared.background_error, None);
        assert!(host.view.shared.custom_background.is_some());
        assert_eq!(fs::read(data_dir.join(BACKGROUND_FILE))?, png_header(1));
        assert_eq!(
            AppSettings::load(&data_dir)?.prefs.background,
            BackgroundStyle::Custom
        );

        host.view.push_intent(HostIntent::ClearBackgroundImage);
        assert!(host.poll_once());

        assert_eq!(host.view.shared.prefs.background, BackgroundStyle::None);
        assert!(host.view.shared.custom_background.is_none());
        assert!(!data_dir.join(BACKGROUND_FILE).exists());
        assert_eq!(
            AppSettings::load(&data_dir)?.prefs.background,
            BackgroundStyle::None
        );
        Ok(())
    }

    #[test]
    fn decode_failure_preserves_previous_background_and_prefs()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let data_dir = dir.path().join("data");
        let good = dir.path().join("good.png");
        let broken = dir.path().join("broken.png");
        fs::write(&good, png_header(1))?;
        fs::write(&broken, png_header(2))?;

        let mut host = AppHost::new_offline(data_dir.clone(), Arc::new(MemorySecretStore::new()));
        host.media
            .set_decoder(Some(Box::new(StubDecoder { succeed: true })));
        host.view.push_intent(HostIntent::SetBackgroundImage(good));
        assert!(host.poll_once());
        assert_eq!(fs::read(data_dir.join(BACKGROUND_FILE))?, png_header(1));

        // Now pick a broken image that passes magic bytes but fails decode.
        host.media
            .set_decoder(Some(Box::new(StubDecoder { succeed: false })));
        host.view
            .push_intent(HostIntent::SetBackgroundImage(broken));
        assert!(host.poll_once());

        assert_eq!(
            host.view.shared.background_error,
            Some(BackgroundError::DecodeFailed)
        );
        assert_eq!(host.view.shared.prefs.background, BackgroundStyle::Custom);
        assert!(host.view.shared.custom_background.is_some());
        assert_eq!(
            fs::read(data_dir.join(BACKGROUND_FILE))?,
            png_header(1),
            "previous background file must remain untouched"
        );
        Ok(())
    }

    #[test]
    fn clear_cancels_in_flight_background_read() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let data_dir = dir.path().join("data");
        let mut host = AppHost::new_offline(data_dir.clone(), Arc::new(MemorySecretStore::new()));
        host.media
            .set_decoder(Some(Box::new(StubDecoder { succeed: true })));

        let stale_gen = host.background_generation;
        host.view.push_intent(HostIntent::ClearBackgroundImage);
        assert!(host.poll_once());

        // Late read from before the clear arrives; it must be ignored.
        assert!(!host.on_background_read(stale_gen, true, Ok(png_header(9))));
        assert_eq!(host.view.shared.prefs.background, BackgroundStyle::None);
        assert!(!data_dir.join(BACKGROUND_FILE).exists());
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
        assert_eq!(
            host.view.shared.background_error,
            Some(BackgroundError::Unsupported)
        );
        assert!(!data_dir.join(BACKGROUND_FILE).exists());
        Ok(())
    }
}
