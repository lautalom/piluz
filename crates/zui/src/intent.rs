//! Outbound user intents from `zui` to `app`, and one-shot Rune frame commands for `main.rs`.

use std::fmt;
use std::path::PathBuf;

use rune::ColorScheme;
use zmodel::{AccountId, UiAction};

use crate::composer::PendingUpload;
use crate::settings::SettingsChange;
use crate::state::{LoginSubmission, PendingSsoCheck, PendingSsoStart, UrlSchemeAction};

/// A browser sign-in intent raised by the login form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SsoIntent {
    Check(PendingSsoCheck),
    Start(PendingSsoStart),
    Cancel,
}

/// An update-notice or Settings-updates button press.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateIntent {
    OpenNotes,
    Install,
    CancelDownload,
    DismissError,
    CheckNow,
}

/// An ordered user intent raised by `zui` for `AppHost` to execute.
///
/// `Debug` omits raw URLs, login secrets, and message or Draft text.
#[derive(Clone, PartialEq, Eq)]
pub enum HostIntent {
    Ui(UiAction),
    Settings(SettingsChange),
    Login(LoginSubmission),
    Sso(SsoIntent),
    UrlScheme(UrlSchemeAction),
    Update(UpdateIntent),
    Upload(PendingUpload),
    /// User picked a local image to use as the window background.
    SetBackgroundImage(PathBuf),
    /// User removed their custom window background image.
    ClearBackgroundImage,
    OpenUrl(String),
    /// User requested saving an uploaded file (`/user_uploads/...`) to the download directory.
    DownloadUpload(String),
    /// Dismisses the most recent download status notice.
    DismissDownloadNotice,
    OpenOrgWindow(AccountId),
    /// User typed or toggled a UI-local filter in a way that reports presence activity.
    UserActivity,
    /// Visible media slots (avatars, custom emoji, Settings profile picture) may have changed.
    MediaDirty,
}

impl HostIntent {
    /// Whether this intent is a pure Draft or message-edit text change that skips a full
    /// sidebar/message re-projection.
    pub fn is_text_edit(&self) -> bool {
        matches!(
            self,
            Self::Ui(
                UiAction::EditDraft { .. }
                    | UiAction::SetNewTopicName { .. }
                    | UiAction::UpdateEditContent(_)
            )
        )
    }

    /// Whether a secondary Organization window hands this intent over to the main window.
    pub fn routes_to_main(&self) -> bool {
        matches!(
            self,
            Self::Settings(_)
                | Self::SetBackgroundImage(_)
                | Self::ClearBackgroundImage
                | Self::Login(_)
                | Self::Sso(_)
                | Self::UrlScheme(_)
                | Self::Update(_)
        )
    }
}

impl fmt::Debug for HostIntent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ui(_) => f.write_str("Ui(..)"),
            Self::Settings(change) => f.debug_tuple("Settings").field(change).finish(),
            Self::Login(login) => f.debug_tuple("Login").field(login).finish(),
            Self::Sso(sso) => f.debug_tuple("Sso").field(sso).finish(),
            Self::UrlScheme(action) => f.debug_tuple("UrlScheme").field(action).finish(),
            Self::Update(update) => f.debug_tuple("Update").field(update).finish(),
            Self::Upload(upload) => f.debug_tuple("Upload").field(upload).finish(),
            Self::SetBackgroundImage(path) => f
                .debug_struct("SetBackgroundImage")
                .field("path_len", &path.as_os_str().len())
                .finish(),
            Self::ClearBackgroundImage => f.write_str("ClearBackgroundImage"),
            Self::OpenUrl(_) => f.debug_tuple("OpenUrl").field(&"[REDACTED]").finish(),
            Self::DownloadUpload(_) => f
                .debug_tuple("DownloadUpload")
                .field(&"[REDACTED]")
                .finish(),
            Self::DismissDownloadNotice => f.write_str("DismissDownloadNotice"),
            Self::OpenOrgWindow(id) => f.debug_tuple("OpenOrgWindow").field(id).finish(),
            Self::UserActivity => f.write_str("UserActivity"),
            Self::MediaDirty => f.write_str("MediaDirty"),
        }
    }
}

/// One-shot Rune `Tx` commands produced by `zui` for `main.rs::poll`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FrameCommands {
    pub font_families: Option<(String, String)>,
    pub color_scheme: Option<ColorScheme>,
    pub scroll_anchor: Option<String>,
    pub reveal_row: Option<String>,
    pub focus_edit_input: bool,
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use crate::state::PiluzViewState;

    pub(crate) fn ui_actions(v: &PiluzViewState) -> Vec<UiAction> {
        v.pending_intents()
            .iter()
            .filter_map(|i| match i {
                HostIntent::Ui(action) => Some(action.clone()),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn drain_ui_actions(v: &mut PiluzViewState) -> Vec<UiAction> {
        v.take_intents_matching(|i| matches!(i, HostIntent::Ui(_)))
            .into_iter()
            .filter_map(|i| match i {
                HostIntent::Ui(action) => Some(action),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn settings_changes(v: &PiluzViewState) -> Vec<SettingsChange> {
        v.pending_intents()
            .iter()
            .filter_map(|i| match i {
                HostIntent::Settings(change) => Some(change.clone()),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn open_urls(v: &PiluzViewState) -> Vec<String> {
        v.pending_intents()
            .iter()
            .filter_map(|i| match i {
                HostIntent::OpenUrl(url) => Some(url.clone()),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn drain_uploads(v: &mut PiluzViewState) -> Vec<PendingUpload> {
        v.take_intents_matching(|i| matches!(i, HostIntent::Upload(_)))
            .into_iter()
            .filter_map(|i| match i {
                HostIntent::Upload(u) => Some(u),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn last_login(v: &PiluzViewState) -> Option<LoginSubmission> {
        v.pending_intents().iter().rev().find_map(|i| match i {
            HostIntent::Login(sub) => Some(sub.clone()),
            _ => None,
        })
    }

    pub(crate) fn last_new_window(v: &PiluzViewState) -> Option<AccountId> {
        v.pending_intents().iter().rev().find_map(|i| match i {
            HostIntent::OpenOrgWindow(id) => Some(id.clone()),
            _ => None,
        })
    }

    pub(crate) fn last_sso_check(v: &PiluzViewState) -> Option<PendingSsoCheck> {
        v.pending_intents().iter().rev().find_map(|i| match i {
            HostIntent::Sso(SsoIntent::Check(c)) => Some(c.clone()),
            _ => None,
        })
    }

    pub(crate) fn last_sso_start(v: &PiluzViewState) -> Option<PendingSsoStart> {
        v.pending_intents().iter().rev().find_map(|i| match i {
            HostIntent::Sso(SsoIntent::Start(s)) => Some(s.clone()),
            _ => None,
        })
    }

    pub(crate) fn last_url_scheme_action(v: &PiluzViewState) -> Option<UrlSchemeAction> {
        v.pending_intents().iter().rev().find_map(|i| match i {
            HostIntent::UrlScheme(a) => Some(*a),
            _ => None,
        })
    }

    pub(crate) fn has_sso_cancel(v: &PiluzViewState) -> bool {
        v.pending_intents()
            .iter()
            .any(|i| matches!(i, HostIntent::Sso(SsoIntent::Cancel)))
    }

    pub(crate) fn has_update(v: &PiluzViewState, intent: UpdateIntent) -> bool {
        v.pending_intents()
            .iter()
            .any(|i| matches!(i, HostIntent::Update(u) if *u == intent))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::PiluzViewState;

    #[test]
    fn intents_preserve_order_and_route_shared_work_to_main() {
        let mut secondary = PiluzViewState::default();
        let mut main = PiluzViewState::default();
        let account = AccountId("acct-1".to_owned());
        secondary.push_action(UiAction::OpenView(zmodel::ActiveView::Unread));
        secondary.push_intent(HostIntent::Settings(SettingsChange::NotificationsMuted(
            true,
        )));
        secondary.push_intent(HostIntent::Update(UpdateIntent::CheckNow));
        secondary.push_intent(HostIntent::OpenUrl("https://example.org".to_owned()));
        secondary.push_intent(HostIntent::OpenOrgWindow(account.clone()));
        secondary.push_intent(HostIntent::UrlScheme(UrlSchemeAction::OptInZulipSso));

        assert!(!secondary.hand_over_to_main(&mut main));
        assert_eq!(
            main.drain_intents(),
            vec![
                HostIntent::Settings(SettingsChange::NotificationsMuted(true)),
                HostIntent::Update(UpdateIntent::CheckNow),
                HostIntent::UrlScheme(UrlSchemeAction::OptInZulipSso),
            ]
        );
        assert_eq!(
            secondary.drain_intents(),
            vec![
                HostIntent::Ui(UiAction::OpenView(zmodel::ActiveView::Unread)),
                HostIntent::OpenUrl("https://example.org".to_owned()),
                HostIntent::OpenOrgWindow(account),
            ]
        );
    }

    #[test]
    fn debug_redacts_open_url_intent() {
        let intent = HostIntent::OpenUrl("https://secret.example.org/token=12345".to_owned());
        let dbg = format!("{intent:?}");
        assert!(!dbg.contains("secret.example.org"), "{dbg}");
        assert!(!dbg.contains("12345"), "{dbg}");
    }
}
