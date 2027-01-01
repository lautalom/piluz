//! Saving `/user_uploads/...` attachments into the configured download directory.

use std::fs::OpenOptions;
use std::io::{ErrorKind, Write};
use std::path::Path;

use zapi::ZulipClient;
use zmodel::AccountId;
use zsync::{MediaFetchError, SyncCommand};
use zui::DownloadNotice;

use super::AppHost;

impl AppHost {
    /// Starts or completes downloading an authorized `/user_uploads/...` URL for the active
    /// Account into [`Self::download_dir`].
    pub(super) fn handle_download_upload(&mut self, url: &str) -> bool {
        let Some(id) = self.app_state.active_account.clone() else {
            self.view.shared.download_notice = Some(DownloadNotice::Failed);
            return true;
        };
        let Some(acct) = self.app_state.account(&id) else {
            self.view.shared.download_notice = Some(DownloadNotice::Failed);
            return true;
        };
        let Ok(realm) = url::Url::parse(&acct.realm_url) else {
            self.view.shared.download_notice = Some(DownloadNotice::Failed);
            return true;
        };
        if !ZulipClient::is_authorized_media_url(&realm, url) {
            self.view.shared.download_notice = Some(DownloadNotice::Failed);
            return true;
        }
        if let Some(bytes) = self.media.cached_bytes(&id, url) {
            self.save_download_bytes(url, &bytes);
            return true;
        }
        self.pending_downloads.insert((id.clone(), url.to_owned()));
        if !self.vault.send_command(
            &id,
            SyncCommand::FetchMedia {
                url: url.to_owned(),
            },
        ) {
            self.pending_downloads.remove(&(id, url.to_owned()));
            self.view.shared.download_notice = Some(DownloadNotice::Failed);
        }
        true
    }

    /// Saves a fetched upload if `(id, url)` was requested by [`Self::handle_download_upload`].
    pub(super) fn finish_pending_download(
        &mut self,
        id: &AccountId,
        url: &str,
        result: &Result<Vec<u8>, MediaFetchError>,
    ) -> bool {
        if !self.pending_downloads.remove(&(id.clone(), url.to_owned())) {
            return false;
        }
        match result {
            Ok(bytes) => self.save_download_bytes(url, bytes),
            Err(err) => {
                tracing::warn!(error = %err.message, "upload download failed");
                self.view.shared.download_notice = Some(DownloadNotice::Failed);
            }
        }
        true
    }

    fn save_download_bytes(&mut self, url: &str, bytes: &[u8]) {
        let dir = match self.download_dir() {
            Ok(dir) => dir,
            Err(err) => {
                tracing::warn!(error = %err, "could not resolve download directory");
                self.view.shared.download_notice = Some(DownloadNotice::Failed);
                return;
            }
        };
        match save_bytes_to_dir(&dir, url, bytes) {
            Ok(file_name) => {
                self.view.shared.download_notice = Some(DownloadNotice::Saved { file_name });
            }
            Err(err) => {
                tracing::warn!(error = %err.kind(), "could not write downloaded file");
                self.view.shared.download_notice = Some(DownloadNotice::Failed);
            }
        }
    }
}

fn save_bytes_to_dir(dir: &Path, url: &str, bytes: &[u8]) -> std::io::Result<String> {
    std::fs::create_dir_all(dir)?;
    let base = sanitize_download_filename(url);
    let (stem, ext) = match base.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !e.is_empty() => (s, Some(e)),
        _ => (base.as_str(), None),
    };
    for attempt in 0..=10_000_u32 {
        let candidate = if attempt == 0 {
            base.clone()
        } else if let Some(ext) = ext {
            format!("{stem} ({attempt}).{ext}")
        } else {
            format!("{stem} ({attempt})")
        };
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.join(&candidate))
        {
            Ok(mut file) => {
                file.write_all(bytes)?;
                file.sync_all()?;
                return Ok(candidate);
            }
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        ErrorKind::AlreadyExists,
        "too many files with the same name",
    ))
}

fn sanitize_download_filename(url: &str) -> String {
    let without_fragment = url.split('#').next().unwrap_or(url);
    let without_query = without_fragment
        .split('?')
        .next()
        .unwrap_or(without_fragment);
    let segment = without_query.rsplit('/').next().unwrap_or("");
    let cleaned: String = segment
        .chars()
        .map(|ch| {
            if ch.is_control() || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
            {
                '_'
            } else {
                ch
            }
        })
        .collect();
    let trimmed = cleaned.trim_start_matches('.').trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return "download".to_owned();
    }
    if trimmed.chars().count() <= 200 {
        return trimmed.to_owned();
    }
    trimmed.chars().take(200).collect()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use zmodel::{AccountId, AccountState, ConnectionState};
    use zplatform::MemorySecretStore;
    use zsync::{MediaFetchError, MediaFetchErrorKind, SyncCommand, SyncSignal};
    use zui::{DownloadNotice, HostIntent, SettingsChange};

    use super::*;
    use crate::accounts::{AccountRes, AccountStores, SupervisorPort};

    struct RecordingSupervisor {
        commands: std::sync::Mutex<Vec<SyncCommand>>,
    }

    impl RecordingSupervisor {
        fn new() -> Self {
            Self {
                commands: std::sync::Mutex::new(Vec::new()),
            }
        }

        fn take(&self) -> Vec<SyncCommand> {
            match self.commands.lock() {
                Ok(mut guard) => std::mem::take(&mut *guard),
                Err(_) => Vec::new(),
            }
        }
    }

    struct SharedSup(Arc<RecordingSupervisor>);

    impl SupervisorPort for SharedSup {
        fn send(&self, cmd: SyncCommand) -> bool {
            match self.0.commands.lock() {
                Ok(mut guard) => {
                    guard.push(cmd);
                    true
                }
                Err(_) => false,
            }
        }

        fn is_stopped(&self) -> bool {
            false
        }

        fn shutdown(
            self: Box<Self>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
            Box::pin(async {})
        }
    }

    #[test]
    fn sanitize_filename_handles_queries_traversal_and_special_chars() {
        assert_eq!(
            sanitize_download_filename("https://chat.zune.test/user_uploads/1/ab/photo.png?x=1#y"),
            "photo.png"
        );
        assert_eq!(
            sanitize_download_filename("https://chat.zune.test/user_uploads/1/.."),
            "download"
        );
        assert_eq!(
            sanitize_download_filename("https://chat.zune.test/user_uploads/1/.hidden.txt"),
            "hidden.txt"
        );
        assert_eq!(
            sanitize_download_filename("https://chat.zune.test/user_uploads/1/a:b*c<.txt"),
            "a_b_c_.txt"
        );
    }

    #[test]
    fn save_bytes_avoids_overwriting_existing_files() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let url = "https://chat.zune.test/user_uploads/1/ab/report.pdf";
        assert_eq!(save_bytes_to_dir(dir.path(), url, b"first")?, "report.pdf");
        assert_eq!(
            save_bytes_to_dir(dir.path(), url, b"second")?,
            "report (1).pdf"
        );
        assert_eq!(
            save_bytes_to_dir(dir.path(), url, b"third")?,
            "report (2).pdf"
        );
        assert_eq!(std::fs::read(dir.path().join("report.pdf"))?, b"first");
        assert_eq!(std::fs::read(dir.path().join("report (1).pdf"))?, b"second");
        assert_eq!(std::fs::read(dir.path().join("report (2).pdf"))?, b"third");
        Ok(())
    }

    #[test]
    fn download_upload_fetches_with_account_and_saves_to_configured_dir()
    -> Result<(), Box<dyn std::error::Error>> {
        let data_dir = tempfile::tempdir()?;
        let dl_dir = tempfile::tempdir()?;
        let dl_str = dl_dir.path().to_str().ok_or("non-utf8 tempdir")?.to_owned();

        let mut host = AppHost::empty(
            Some(data_dir.path().to_path_buf()),
            Arc::new(MemorySecretStore::new()),
        );
        let acct_id = AccountId("acct-dl".to_owned());
        let realm = "https://chat.zune.test".to_owned();
        let sup = Arc::new(RecordingSupervisor::new());
        let AccountStores {
            store,
            outbox,
            media,
        } = AccountStores::open(data_dir.path(), &acct_id)?;
        let mut res = AccountRes::new(store, outbox);
        res.supervisor = Some(Box::new(SharedSup(Arc::clone(&sup))));
        host.vault.insert_res(acct_id.clone(), res);
        host.media.attach_account(acct_id.clone(), media, &realm);
        host.app_state
            .accounts
            .push(AccountState::new(acct_id.clone(), &realm));
        host.app_state.active_account = Some(acct_id.clone());
        host.on_signal(
            acct_id.clone(),
            SyncSignal::ConnectionState(ConnectionState::Connected),
        );
        host.view
            .push_intent(HostIntent::Settings(SettingsChange::DownloadDir(Some(
                dl_str,
            ))));
        assert!(host.poll_once());

        let upload_url = format!("{realm}/user_uploads/1/ab/diagram.png");
        host.view
            .push_intent(HostIntent::DownloadUpload(upload_url.clone()));
        assert!(host.poll_once());

        let cmds = sup.take();
        assert!(
            cmds.iter()
                .any(|c| matches!(c, SyncCommand::FetchMedia { url } if url == &upload_url)),
            "{cmds:?}"
        );

        host.on_signal(
            acct_id.clone(),
            SyncSignal::MediaFetched {
                url: upload_url.clone(),
                result: Ok(b"png-bytes".to_vec()),
            },
        );
        assert_eq!(
            host.view.shared.download_notice,
            Some(DownloadNotice::Saved {
                file_name: "diagram.png".to_owned()
            })
        );
        assert_eq!(
            std::fs::read(dl_dir.path().join("diagram.png"))?,
            b"png-bytes"
        );

        // Failed fetch surfaces DownloadNotice::Failed.
        let other_url = format!("{realm}/user_uploads/1/cd/missing.png");
        host.view
            .push_intent(HostIntent::DownloadUpload(other_url.clone()));
        assert!(host.poll_once());
        host.on_signal(
            acct_id,
            SyncSignal::MediaFetched {
                url: other_url,
                result: Err(MediaFetchError {
                    kind: MediaFetchErrorKind::Permanent,
                    message: "HTTP 404".to_owned(),
                }),
            },
        );
        assert_eq!(
            host.view.shared.download_notice,
            Some(DownloadNotice::Failed)
        );
        Ok(())
    }
}
