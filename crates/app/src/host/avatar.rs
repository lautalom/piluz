//! Changing the user's profile picture: reading and checking the picked file, and handing it to the
//! supervisor.

use std::path::{Path, PathBuf};

use zmodel::{
    AccountId, AvatarError, AvatarUpdateState, DEFAULT_MAX_AVATAR_FILE_SIZE_MIB, ModelInput,
};
use zsync::SyncCommand;

use super::{AppHost, HostEvent, ReadError, read_capped, send_event};

/// An image file that can be uploaded as a profile picture. No `Debug`, since it holds the image.
pub(super) struct Picture {
    /// `avatar` with the extension of the format. The server goes by the extension, and the user's
    /// own file name is not sent.
    filename: &'static str,
    bytes: Vec<u8>,
}

/// The file extension of a supported image, from its first bytes.
pub(super) fn image_extension(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => Some("png"),
        [0xff, 0xd8, 0xff, ..] => Some("jpg"),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some("gif"),
        [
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
        ] => Some("webp"),
        _ => None,
    }
}

/// The name to upload an image under, from its first bytes. `None` for a format that the file
/// picker does not offer.
fn picture_filename(bytes: &[u8]) -> Option<&'static str> {
    match image_extension(bytes)? {
        "png" => Some("avatar.png"),
        "jpg" => Some("avatar.jpg"),
        "gif" => Some("avatar.gif"),
        "webp" => Some("avatar.webp"),
        _ => None,
    }
}

/// Reads the picture at `path`. Runs on a blocking thread.
fn read_picture(path: &Path, max_bytes: u64) -> Result<Picture, AvatarError> {
    let bytes = read_capped(path, max_bytes).map_err(|err| match err {
        ReadError::NotRegular | ReadError::Unreadable => AvatarError::Unreadable,
        ReadError::TooLarge => AvatarError::TooLarge,
        ReadError::Empty => AvatarError::Unsupported,
    })?;
    let filename = picture_filename(&bytes).ok_or(AvatarError::Unsupported)?;
    Ok(Picture { filename, bytes })
}

impl AppHost {
    /// Reads the picture at `path` on a blocking thread of the network runtime. It comes back as
    /// [`HostEvent::PictureRead`].
    pub(super) fn start_avatar_upload(&mut self, account: AccountId, path: PathBuf) {
        let Some(runtime) = &self.runtime else {
            self.avatar_failed(account, AvatarError::Offline);
            return;
        };
        let limit_mib = self
            .app_state
            .account(&account)
            .map_or(DEFAULT_MAX_AVATAR_FILE_SIZE_MIB, |a| {
                a.max_avatar_file_size_mib
            });
        let max_bytes = limit_mib.saturating_mul(1024 * 1024);
        let events = self.events_tx.clone();
        let waker = self.waker.clone();
        runtime.spawn_blocking(move || {
            let result = read_picture(&path, max_bytes);
            send_event(&events, &waker, HostEvent::PictureRead { account, result });
        });
    }

    /// Uploads a picture that was read, unless its Account was removed or signed in again since.
    pub(super) fn on_picture_read(
        &mut self,
        account: AccountId,
        result: Result<Picture, AvatarError>,
    ) {
        let waiting = self
            .app_state
            .account(&account)
            .is_some_and(|a| a.avatar_update_state == AvatarUpdateState::Updating);
        if !waiting {
            return;
        }
        match result {
            Ok(Picture { filename, bytes }) => {
                let filename = filename.to_owned();
                self.send_avatar_command(account, SyncCommand::UploadAvatar { filename, bytes });
            }
            Err(reason) => {
                tracing::info!(account = %account, "profile picture refused before upload");
                self.avatar_failed(account, reason);
            }
        }
    }

    pub(super) fn send_avatar_command(&mut self, account: AccountId, command: SyncCommand) {
        if !self.send_command(&account, command) {
            self.avatar_failed(account, AvatarError::Offline);
        }
    }

    fn avatar_failed(&mut self, account: AccountId, reason: AvatarError) {
        self.reduce_and_run(ModelInput::AvatarUpdated {
            account,
            result: Err(reason),
        });
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error;

    use super::*;

    const SERVER_LIMIT_BYTES: u64 = 2 * 1024 * 1024;

    fn refusal(path: &Path) -> Option<AvatarError> {
        read_picture(path, SERVER_LIMIT_BYTES).err()
    }

    #[test]
    fn a_picture_is_named_after_its_content() {
        for (bytes, name) in [
            (&b"\x89PNG\r\n\x1a\nrest"[..], Some("avatar.png")),
            (b"\xff\xd8\xff\xe0rest", Some("avatar.jpg")),
            (b"GIF87a", Some("avatar.gif")),
            (b"GIF89arest", Some("avatar.gif")),
            (b"RIFF\x10\x00\x00\x00WEBPVP8 ", Some("avatar.webp")),
            (b"RIFF\x10\x00\x00\x00WAVEfmt ", None),
            (b"GIF88a", None),
            (b"\x89PNG", None),
            (b"BM", None),
            (b"<svg/>", None),
            (b"", None),
        ] {
            assert_eq!(picture_filename(bytes), name, "{bytes:?}");
        }
    }

    #[test]
    fn a_picture_is_read_up_to_the_limit() -> Result<(), Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("me.txt");
        let limit = usize::try_from(SERVER_LIMIT_BYTES)?;
        let mut bytes = b"GIF89a".to_vec();
        bytes.resize(limit, 0);
        std::fs::write(&path, &bytes)?;
        let picture = read_picture(&path, SERVER_LIMIT_BYTES).map_err(|e| format!("{e:?}"))?;
        assert_eq!(picture.filename, "avatar.gif");
        assert_eq!(picture.bytes.len(), limit);

        bytes.push(0);
        std::fs::write(&path, &bytes)?;
        assert_eq!(refusal(&path), Some(AvatarError::TooLarge));
        std::fs::write(&path, b"")?;
        assert_eq!(refusal(&path), Some(AvatarError::Unsupported));
        assert_eq!(refusal(dir.path()), Some(AvatarError::Unreadable));
        let missing = dir.path().join("missing.png");
        assert_eq!(refusal(&missing), Some(AvatarError::Unreadable));
        Ok(())
    }

    #[test]
    fn a_picture_nobody_waits_for_is_dropped() -> Result<(), Box<dyn Error>> {
        let secrets = std::sync::Arc::new(zplatform::MemorySecretStore::new());
        let mut host = AppHost::empty(None, secrets);
        let id = AccountId("acct-avatar".to_owned());
        let acct = zmodel::AccountState::new(id.clone(), "https://chat.zune.test/");
        host.app_state.accounts.push(acct);
        host.on_picture_read(id.clone(), Err(AvatarError::TooLarge));
        let state = |host: &AppHost| host.app_state.accounts[0].avatar_update_state.clone();
        assert_eq!(state(&host), AvatarUpdateState::Idle);

        // One that is waited for fails when the connection is gone by then.
        host.app_state.accounts[0].avatar_update_state = AvatarUpdateState::Updating;
        let picture = Picture {
            filename: "avatar.png",
            bytes: vec![1],
        };
        host.on_picture_read(id, Ok(picture));
        let offline = AvatarUpdateState::Failed(AvatarError::Offline);
        assert_eq!(state(&host), offline);
        Ok(())
    }
}
