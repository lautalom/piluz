use std::fmt;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use zmodel::{AccountId, ConversationKey, DraftText};

use crate::{StoreError, private};

const INCOMING_DIR: &str = "incoming-drafts";
const WAITING: &str = "json";
const SET_ASIDE: &str = "rejected";

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncomingDraft {
    pub account: AccountId,
    pub conversation: ConversationKey,
    pub text: DraftText,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send_before_unix_ms: Option<i64>,
}

impl fmt::Debug for IncomingDraft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IncomingDraft")
            .field("account", &self.account)
            .field("text", &self.text)
            .field("send_before_unix_ms", &self.send_before_unix_ms)
            .finish_non_exhaustive()
    }
}

pub fn leave_incoming_draft(data_dir: &Path, draft: &IncomingDraft) -> Result<PathBuf, StoreError> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = data_dir.join(INCOMING_DIR);
    private::create_dir_all(&dir)?;
    private::restrict(&dir);
    let since_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let name_in_order_of_arrival = format!(
        "{:020}-{}-{:06}.{WAITING}",
        since_epoch.as_nanos(),
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed),
    );
    let file = dir.join(name_in_order_of_arrival);
    private::write_atomic(&file, &serde_json::to_vec(draft)?)?;
    Ok(file)
}

pub fn claim_incoming_draft(file: &Path) -> Result<bool, StoreError> {
    match fs::remove_file(file) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

pub fn incoming_draft_files(data_dir: &Path) -> Result<Vec<PathBuf>, StoreError> {
    let entries = match fs::read_dir(data_dir.join(INCOMING_DIR)) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let mut files = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == WAITING) {
            files.push(path);
        }
    }
    files.sort_unstable();
    Ok(files)
}

pub fn read_incoming_draft(file: &Path) -> Result<IncomingDraft, StoreError> {
    Ok(serde_json::from_slice(&fs::read(file)?)?)
}

pub fn set_aside_incoming_draft(file: &Path) -> Result<(), StoreError> {
    Ok(fs::rename(file, file.with_extension(SET_ASIDE))?)
}

pub fn remove_incoming_drafts_of(data_dir: &Path, account: &AccountId) -> Result<(), StoreError> {
    for file in incoming_draft_files(data_dir)? {
        if read_incoming_draft(&file).is_ok_and(|draft| draft.account == *account) {
            fs::remove_file(file)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use zmodel::{ChannelId, UserId};

    fn draft(account: &str, conversation: ConversationKey, text: &str) -> IncomingDraft {
        IncomingDraft {
            account: AccountId(account.to_owned()),
            conversation,
            text: DraftText(text.to_owned()),
            send_before_unix_ms: None,
        }
    }

    #[test]
    fn drafts_are_read_back_in_the_order_they_were_left() -> Result<(), StoreError> {
        let data = tempfile::tempdir()?;
        assert!(incoming_draft_files(data.path())?.is_empty());
        let topic = ConversationKey::channel_topic(ChannelId(5), "Ünïcode \"topic\"");
        let dm = ConversationKey::direct_message([UserId(10), UserId(11)]);
        let left = [
            draft("acct-a", topic, "line one\nline two"),
            draft("acct-b", dm.clone(), "second"),
            draft("acct-a", dm, "third"),
        ];
        for one in &left {
            leave_incoming_draft(data.path(), one)?;
        }
        let read: Vec<_> = incoming_draft_files(data.path())?
            .iter()
            .map(|file| read_incoming_draft(file))
            .collect::<Result<_, _>>()?;
        assert_eq!(read, left);
        assert!(!format!("{read:?}").contains("second"));
        Ok(())
    }

    #[test]
    fn only_one_side_can_claim_a_file() -> Result<(), StoreError> {
        let data = tempfile::tempdir()?;
        let dm = ConversationKey::direct_message([UserId(10)]);
        let file = leave_incoming_draft(data.path(), &draft("acct-a", dm, "text"))?;
        assert!(claim_incoming_draft(&file)?);
        assert!(!claim_incoming_draft(&file)?);
        Ok(())
    }

    #[test]
    fn a_draft_from_0_11_has_no_send_time_and_0_11_can_read_one_that_has()
    -> Result<(), Box<dyn std::error::Error>> {
        #[derive(Deserialize)]
        struct IncomingDraftIn011 {
            text: DraftText,
        }
        let mut one = draft("a", ConversationKey::direct_message([UserId(1)]), "hi");
        let json = serde_json::to_string(&one)?;
        assert!(!json.contains("send_before"), "{json}");
        assert_eq!(serde_json::from_str::<IncomingDraft>(&json)?, one);
        one.send_before_unix_ms = Some(5);
        let read: IncomingDraftIn011 = serde_json::from_str(&serde_json::to_string(&one)?)?;
        assert_eq!(read.text, one.text);
        Ok(())
    }

    #[test]
    fn a_file_set_aside_no_longer_waits_and_keeps_its_content() -> Result<(), StoreError> {
        let data = tempfile::tempdir()?;
        let dir = data.path().join(INCOMING_DIR);
        fs::create_dir(&dir)?;
        fs::write(dir.join("1.json"), "not json")?;
        fs::write(dir.join(".zstore-1-0.tmp"), "half written")?;
        let files = incoming_draft_files(data.path())?;
        assert_eq!(files, [dir.join("1.json")]);
        assert!(read_incoming_draft(&files[0]).is_err());
        set_aside_incoming_draft(&files[0])?;
        assert!(incoming_draft_files(data.path())?.is_empty());
        assert_eq!(fs::read_to_string(dir.join("1.rejected"))?, "not json");
        Ok(())
    }

    #[test]
    fn removing_an_account_removes_only_its_waiting_drafts() -> Result<(), StoreError> {
        let data = tempfile::tempdir()?;
        let dm = ConversationKey::direct_message([UserId(10)]);
        for account in ["acct-a", "acct-b", "acct-a"] {
            leave_incoming_draft(data.path(), &draft(account, dm.clone(), "text"))?;
        }
        remove_incoming_drafts_of(data.path(), &AccountId("acct-a".to_owned()))?;
        let files = incoming_draft_files(data.path())?;
        assert_eq!(files.len(), 1);
        assert_eq!(read_incoming_draft(&files[0])?.account.0, "acct-b");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn waiting_drafts_are_owner_only() -> Result<(), StoreError> {
        use std::os::unix::fs::PermissionsExt;
        let data = tempfile::tempdir()?;
        let dm = ConversationKey::direct_message([UserId(10)]);
        leave_incoming_draft(data.path(), &draft("acct-a", dm, "text"))?;
        let mode = |path: &Path| fs::metadata(path).map(|m| m.permissions().mode() & 0o777);
        assert_eq!(mode(&data.path().join(INCOMING_DIR))?, 0o700);
        assert_eq!(mode(&incoming_draft_files(data.path())?[0])?, 0o600);
        Ok(())
    }
}
