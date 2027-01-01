//! The user's profile picture in Settings: what it is now, and the buttons that change it.
//!
//! The file picker only names a file. `app` reads and checks it when it runs
//! [`UiAction::UploadAvatar`].

use std::fmt;

use rune::{El, FileDialogOptions, TextStyle, Tx, col, row, text};
use zmodel::{
    AccountId, AccountState, AvatarError, AvatarUpdateState, ConnectionState, OwnUpdateState,
    UiAction, UserId, UserStatus,
};

use crate::composer::small_button;
use crate::default_avatars::{preset_avatar_picker, user_avatar};
use crate::i18n::{Tr, t};
use crate::settings::section;
use crate::state::{HasViewState, PiluzViewState, initials, user_name};
use crate::theme::{HEADING, Palette, SMALL};
use crate::view::push_action;

/// Diameter of the profile picture preview in Settings -> Account.
pub(crate) const PROFILE_AVATAR_SIZE: f32 = 72.0;

/// Initials typography scaled for [`PROFILE_AVATAR_SIZE`].
const PROFILE_INITIALS: TextStyle = TextStyle::new(24.0, 600.0);

/// Extensions of the image formats the file picker offers.
const PICTURE_EXTENSIONS: [&str; 5] = ["png", "jpg", "jpeg", "gif", "webp"];

/// The signed-in user of one Account, as Settings shows them. `Debug` leaves out the name, the
/// user's ID, and the picture's URL.
#[derive(Clone, PartialEq, Eq)]
pub struct ProfileView {
    pub account: AccountId,
    pub user_id: Option<UserId>,
    pub name: String,
    /// The absolute URL of the picture. The initials stand in without one.
    pub avatar_url: Option<String>,
    /// The user uploaded the picture, so it can be removed.
    pub has_custom_picture: bool,
    /// The Organization does not let its users change their picture.
    pub changes_disabled: bool,
    pub update: AvatarUpdateState,
    pub max_picture_mib: u64,
    /// Others can see when the user is online. `false` is invisible.
    pub presence_enabled: bool,
    /// The Organization shows nobody's presence.
    pub presence_disabled: bool,
    pub presence_update: OwnUpdateState<bool>,
    pub status: UserStatus,
    pub status_update: OwnUpdateState<UserStatus>,
}

impl fmt::Debug for ProfileView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProfileView")
            .field("account", &self.account)
            .field("has_user_id", &self.user_id.is_some())
            .field("has_avatar", &self.avatar_url.is_some())
            .field("has_custom_picture", &self.has_custom_picture)
            .field("changes_disabled", &self.changes_disabled)
            .field("update", &self.update)
            .field("presence_enabled", &self.presence_enabled)
            .field("presence_disabled", &self.presence_disabled)
            .field("presence_update", &self.presence_update)
            .field("status", &self.status)
            .field("status_update", &self.status_update)
            .finish_non_exhaustive()
    }
}

impl PiluzViewState {
    pub(crate) fn project_profile(&mut self, acct: &AccountState) -> ProfileView {
        let shown = self.profile.as_ref().map(|p| &p.update);
        if shown.is_some_and(|update| *update != acct.avatar_update_state) {
            self.picture_picker_failed = false;
        }
        let tr = self.tr();
        let me = acct.user_id;
        ProfileView {
            account: acct.id.clone(),
            user_id: me,
            name: me.map_or_else(String::new, |id| user_name(acct, tr, id).to_owned()),
            avatar_url: me.and_then(|id| self.avatar_url(acct, id)),
            has_custom_picture: acct.has_custom_avatar(),
            changes_disabled: acct.avatar_changes_disabled,
            update: acct.avatar_update_state.clone(),
            max_picture_mib: acct.max_avatar_file_size_mib,
            presence_enabled: acct.user_presence_enabled,
            presence_disabled: acct.presence_disabled,
            presence_update: acct.presence_update.clone(),
            status: acct.own_status.clone(),
            status_update: acct.status_update.clone(),
        }
    }
}

/// Opens the file picker for a new picture. As with attachments, the answer goes to the Account the
/// picker was opened in, and only one picker opens at a time.
fn choose_picture<S: HasViewState>(s: &mut S, tx: &mut Tx) {
    let v = s.view_state_mut();
    if v.composer.file_dialog_open {
        return;
    }
    let Some(account) = v.profile.as_ref().map(|p| p.account.clone()) else {
        return;
    };
    let tr = v.tr();
    let options = FileDialogOptions {
        title: t!(tr, "settings.picture_change").to_owned(),
        ..FileDialogOptions::default()
    }
    .filter(t!(tr, "settings.picture_images"), &PICTURE_EXTENSIONS);
    v.picture_picker_failed = false;
    v.composer.file_dialog_open = true;
    tx.open_file(options, move |s: &mut S, result, _: &mut Tx| {
        let v = s.view_state_mut();
        v.composer.file_dialog_open = false;
        match result {
            Ok(Some(path)) => v.push_action(UiAction::UploadAvatar { account, path }),
            Ok(None) => {}
            Err(_) if v.profile.as_ref().is_some_and(|p| p.account == account) => {
                v.picture_picker_failed = true;
            }
            Err(_) => {}
        }
    });
}

/// Why the last change did not happen.
fn failure(tr: Tr, error: &AvatarError, max_picture_mib: u64) -> String {
    match error {
        AvatarError::Offline => t!(tr, "settings.picture_no_connection").to_owned(),
        AvatarError::Unreadable => t!(tr, "settings.picture_unreadable").to_owned(),
        AvatarError::TooLarge => {
            t!(tr, "settings.picture_too_large", limit = max_picture_mib).to_string()
        }
        AvatarError::Unsupported => t!(tr, "settings.picture_unsupported").to_owned(),
        AvatarError::Request(reason) => {
            t!(tr, "settings.picture_failed", reason = reason.as_str()).to_string()
        }
    }
}

/// The section of Settings for the user's picture in the Organization on screen.
pub(crate) fn picture<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    profile: &ProfileView,
) -> El {
    let tr = v.tr();
    let updating = profile.update == AvatarUpdateState::Updating;
    let offline = v.status.connection != ConnectionState::Connected;
    let note = if profile.changes_disabled {
        Some(t!(tr, "settings.picture_disabled"))
    } else if updating {
        Some(t!(tr, "settings.picture_updating"))
    } else if offline {
        Some(t!(tr, "settings.picture_offline"))
    } else {
        None
    };
    let error = match &profile.update {
        _ if v.picture_picker_failed => Some(t!(tr, "settings.picture_no_picker").to_owned()),
        // The note says it already.
        AvatarUpdateState::Failed(AvatarError::Offline) if offline => None,
        AvatarUpdateState::Failed(error) => Some(failure(tr, error, profile.max_picture_mib)),
        AvatarUpdateState::Idle | AvatarUpdateState::Updating => None,
    };
    let button = |key: &'static str, label: &str| {
        small_button(p, key, label, label, false).disabled(updating || offline)
    };
    // Beside the name, or under it together where the dialog has no room for that.
    let buttons = (!profile.changes_disabled).then(|| {
        row()
            .key("buttons")
            .max_w_full()
            .flex_wrap()
            .gap(8.0)
            .child(
                button("settings-change-picture", t!(tr, "settings.picture_change"))
                    .on_press(choose_picture::<S>),
            )
            .children(profile.has_custom_picture.then(|| {
                button("settings-remove-picture", t!(tr, "settings.picture_remove"))
                    .on_press(push_action::<S>(UiAction::ResetAvatar))
            }))
    });
    let pixels = profile
        .avatar_url
        .as_ref()
        .and_then(|url| v.media.pixels(url));
    let line = |key: &'static str, line: String| {
        text(line)
            .key(key)
            .font(SMALL)
            .color(p.text_muted)
            .w_full()
            .wrap_anywhere()
    };
    section(p, "settings-picture", t!(tr, "settings.picture"))
        .child(
            row()
                .key("profile")
                .w_full()
                .flex_wrap()
                .gap(14.0)
                .center_y()
                .child(user_avatar(
                    p,
                    pixels,
                    profile.has_custom_picture,
                    v.default_avatar_for(&profile.account),
                    &initials(&profile.name),
                    profile.user_id.map_or(0, |id| id.0),
                    PROFILE_AVATAR_SIZE,
                    PROFILE_INITIALS,
                    None,
                    p.sidebar,
                ))
                .child(
                    col()
                        .key("who")
                        .grow(1.0)
                        .min_w(140.0)
                        .gap(8.0)
                        .child(
                            text(profile.name.clone())
                                .key("user")
                                .font(HEADING)
                                .color(p.text)
                                .w_full()
                                .truncate(),
                        )
                        .children(buttons),
                ),
        )
        .children(note.map(|note| line("note", note.to_owned()).role("status")))
        .children(error.map(|error| line("error", error).role("alert").color(p.danger)))
        .child(preset_avatar_picker::<S>(
            p,
            v,
            profile,
            "settings-avatar",
            "settings-avatar-reset",
        ))
}
