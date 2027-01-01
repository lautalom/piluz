//! Window-level mutually exclusive overlays managed as a single state machine on
//! [`PiluzViewState`].

use std::fmt;

use crate::intent::HostIntent;

use zmodel::{ChannelId, ConversationKey};

use crate::channel_browser::ChannelBrowserState;
use crate::dm_picker::DmPickerState;
use crate::forward::ForwardState;
use crate::mcp_status::McpPanelState;
use crate::message_menu::MessageMenuState;
use crate::settings::SettingsSection;
use crate::state::PiluzViewState;

/// Sub-menu anchored over the Settings dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsMenu {
    FontFamily,
    UpdateFrequency,
}

/// State of the Settings dialog while open.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SettingsOverlay {
    pub(crate) section: SettingsSection,
    pub menu: Option<SettingsMenu>,
}

/// State of the Inbox DM right-click context menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DmMenuState {
    pub conversation: ConversationKey,
    pub confirming_delete: Option<zmodel::MessageId>,
}

/// State of the Channel customization popover (color + representative emoji).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelCustomizeState {
    pub channel_id: ChannelId,
    pub emoji_category: usize,
}

/// Mutually exclusive window-level overlay shown above the main panes.
#[derive(Debug, Clone)]
pub enum ActiveOverlay {
    OrgSwitcher,
    ChannelMenu(ChannelId),
    ChannelCustomize(ChannelCustomizeState),
    DmMenu(DmMenuState),
    MessageMenu(MessageMenuState),
    ScheduleMenu,
    Forward(ForwardState),
    DmPicker(DmPickerState),
    ChannelBrowser(ChannelBrowserState),
    Settings(SettingsOverlay),
    ShortcutsHelp,
    ImageViewer(ImageViewerState),
    McpPanel(McpPanelState),
    /// The dialog for the user's own presence and status.
    OwnStatus,
}

/// An uploaded image shown over the window.
///
/// `Debug` prints nothing of it: the URLs name uploads and the text is from a message.
#[derive(Clone, PartialEq, Eq)]
pub struct ImageViewerState {
    /// The image as the message shows it, which is drawn until the upload is decoded.
    pub preview: String,
    /// The upload itself.
    pub full: String,
    pub alt: String,
    /// The size of the upload, when the server gave it.
    pub dimensions: Option<(u32, u32)>,
}

impl fmt::Debug for ImageViewerState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ImageViewerState(..)")
    }
}

impl ActiveOverlay {
    /// Whether this overlay belongs to the active Account and closes when switching Organizations.
    pub fn is_account_scoped(&self) -> bool {
        matches!(
            self,
            Self::ChannelMenu(_)
                | Self::ChannelCustomize(_)
                | Self::DmMenu(_)
                | Self::MessageMenu(_)
                | Self::ScheduleMenu
                | Self::Forward(_)
                | Self::DmPicker(_)
                | Self::ChannelBrowser(_)
                | Self::ImageViewer(_)
                | Self::OwnStatus
        )
    }

    /// Whether this overlay blocks single-key navigation shortcuts while open.
    pub fn blocks_single_key_shortcuts(&self) -> bool {
        matches!(
            self,
            Self::DmPicker(_)
                | Self::Forward(_)
                | Self::ChannelBrowser(_)
                | Self::Settings(_)
                | Self::ImageViewer(_)
                | Self::McpPanel(_)
                | Self::OwnStatus
        )
    }
}

impl PiluzViewState {
    /// Opens `overlay`, replacing any previous overlay and clearing pane-local popups that must
    /// not coexist with a window-level overlay.
    pub fn open_overlay(&mut self, overlay: ActiveOverlay) {
        let touched_message_menu = matches!(self.overlay, Some(ActiveOverlay::MessageMenu(_)))
            || matches!(overlay, ActiveOverlay::MessageMenu(_));
        if !matches!(overlay, ActiveOverlay::ShortcutsHelp) {
            self.emoji_picker = None;
        }
        self.close_remove_question();
        self.overlay = Some(overlay);
        if touched_message_menu {
            self.messages_version = self.messages_version.wrapping_add(1);
        }
    }

    /// Closes whichever window-level overlay is open, if any.
    pub fn close_overlay(&mut self) {
        let had_message_menu = matches!(self.overlay, Some(ActiveOverlay::MessageMenu(_)));
        let had_viewer = self.image_viewer().is_some();
        self.overlay = None;
        self.avatar_picker_open = false;
        if had_viewer {
            // The large image goes, which can make room for one it pushed out.
            self.prune_media();
            if self.wants_dropped_media() {
                self.push_intent(HostIntent::MediaDirty);
            }
        }
        if had_message_menu {
            self.messages_version = self.messages_version.wrapping_add(1);
        }
    }

    /// Closes any overlay scoped to the active Account while keeping global overlays
    /// (Settings, Organization switcher, shortcuts help) intact.
    pub fn clear_account_overlays(&mut self) {
        if self
            .overlay
            .as_ref()
            .is_some_and(ActiveOverlay::is_account_scoped)
        {
            self.close_overlay();
        }
    }

    /// Opens Settings at the last visited section, closing any open sub-menu.
    pub fn open_settings(&mut self) {
        let section = self.last_settings_section;
        self.restart_status_editor();
        self.settings_drag = None;
        self.open_overlay(ActiveOverlay::Settings(SettingsOverlay {
            section,
            menu: None,
        }));
    }

    pub(crate) fn select_settings_section(&mut self, section: SettingsSection) {
        self.last_settings_section = section;
        if let Some(settings) = self.settings_overlay_mut() {
            settings.section = section;
            settings.menu = None;
        }
    }

    #[cfg(test)]
    pub(crate) fn open_settings_at(&mut self, section: SettingsSection) {
        self.last_settings_section = section;
        self.open_overlay(ActiveOverlay::Settings(SettingsOverlay {
            section,
            menu: None,
        }));
    }

    pub fn close_settings(&mut self) {
        if self.is_settings_open() {
            self.close_overlay();
        }
    }

    pub fn open_shortcuts_help(&mut self) {
        self.open_overlay(ActiveOverlay::ShortcutsHelp);
    }

    pub fn toggle_shortcuts_help(&mut self) {
        if self.is_shortcuts_help_open() {
            self.close_overlay();
        } else {
            self.open_overlay(ActiveOverlay::ShortcutsHelp);
        }
    }

    pub fn is_settings_open(&self) -> bool {
        matches!(self.overlay, Some(ActiveOverlay::Settings(_)))
    }

    pub fn is_org_switcher_open(&self) -> bool {
        matches!(self.overlay, Some(ActiveOverlay::OrgSwitcher))
    }

    pub fn is_shortcuts_help_open(&self) -> bool {
        matches!(self.overlay, Some(ActiveOverlay::ShortcutsHelp))
    }

    pub fn is_mcp_panel_open(&self) -> bool {
        matches!(self.overlay, Some(ActiveOverlay::McpPanel(_)))
    }

    pub fn mcp_panel(&self) -> Option<&McpPanelState> {
        match &self.overlay {
            Some(ActiveOverlay::McpPanel(panel)) => Some(panel),
            _ => None,
        }
    }

    pub fn channel_menu(&self) -> Option<ChannelId> {
        match self.overlay {
            Some(ActiveOverlay::ChannelMenu(id)) => Some(id),
            _ => None,
        }
    }

    pub fn channel_customize(&self) -> Option<ChannelCustomizeState> {
        match self.overlay {
            Some(ActiveOverlay::ChannelCustomize(state)) => Some(state),
            _ => None,
        }
    }

    pub fn channel_customize_mut(&mut self) -> Option<&mut ChannelCustomizeState> {
        match &mut self.overlay {
            Some(ActiveOverlay::ChannelCustomize(state)) => Some(state),
            _ => None,
        }
    }

    pub fn dm_menu(&self) -> Option<&ConversationKey> {
        match &self.overlay {
            Some(ActiveOverlay::DmMenu(state)) => Some(&state.conversation),
            _ => None,
        }
    }

    pub fn dm_menu_state(&self) -> Option<&DmMenuState> {
        match &self.overlay {
            Some(ActiveOverlay::DmMenu(state)) => Some(state),
            _ => None,
        }
    }

    pub fn open_dm_menu(&mut self, conversation: ConversationKey) {
        self.open_overlay(ActiveOverlay::DmMenu(DmMenuState {
            conversation,
            confirming_delete: None,
        }));
    }

    pub fn image_viewer(&self) -> Option<&ImageViewerState> {
        match &self.overlay {
            Some(ActiveOverlay::ImageViewer(state)) => Some(state),
            _ => None,
        }
    }

    pub fn message_menu(&self) -> Option<MessageMenuState> {
        match self.overlay {
            Some(ActiveOverlay::MessageMenu(menu)) => Some(menu),
            _ => None,
        }
    }

    pub fn is_schedule_menu_open(&self) -> bool {
        matches!(self.overlay, Some(ActiveOverlay::ScheduleMenu))
    }

    pub fn forward(&self) -> Option<&ForwardState> {
        match &self.overlay {
            Some(ActiveOverlay::Forward(forward)) => Some(forward),
            _ => None,
        }
    }

    pub fn forward_mut(&mut self) -> Option<&mut ForwardState> {
        match &mut self.overlay {
            Some(ActiveOverlay::Forward(forward)) => Some(forward),
            _ => None,
        }
    }

    pub fn take_forward(&mut self) -> Option<ForwardState> {
        if matches!(self.overlay, Some(ActiveOverlay::Forward(_))) {
            match self.overlay.take() {
                Some(ActiveOverlay::Forward(forward)) => Some(forward),
                _ => None,
            }
        } else {
            None
        }
    }

    pub fn dm_picker(&self) -> Option<&DmPickerState> {
        match &self.overlay {
            Some(ActiveOverlay::DmPicker(picker)) => Some(picker),
            _ => None,
        }
    }

    pub fn dm_picker_mut(&mut self) -> Option<&mut DmPickerState> {
        match &mut self.overlay {
            Some(ActiveOverlay::DmPicker(picker)) => Some(picker),
            _ => None,
        }
    }

    pub fn channel_browser(&self) -> Option<&ChannelBrowserState> {
        match &self.overlay {
            Some(ActiveOverlay::ChannelBrowser(browser)) => Some(browser),
            _ => None,
        }
    }

    pub fn channel_browser_mut(&mut self) -> Option<&mut ChannelBrowserState> {
        match &mut self.overlay {
            Some(ActiveOverlay::ChannelBrowser(browser)) => Some(browser),
            _ => None,
        }
    }

    pub fn settings_overlay(&self) -> Option<&SettingsOverlay> {
        match &self.overlay {
            Some(ActiveOverlay::Settings(settings)) => Some(settings),
            _ => None,
        }
    }

    pub fn settings_overlay_mut(&mut self) -> Option<&mut SettingsOverlay> {
        match &mut self.overlay {
            Some(ActiveOverlay::Settings(settings)) => Some(settings),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use zmodel::{ChannelId, MessageId};

    use super::*;

    #[test]
    fn opening_any_overlay_replaces_the_previous_one_and_clears_menus() {
        let mut v = PiluzViewState::default();
        v.open_settings();
        if let Some(s) = v.settings_overlay_mut() {
            s.menu = Some(SettingsMenu::FontFamily);
        }
        assert!(v.is_settings_open());
        v.open_shortcuts_help();
        assert!(v.is_shortcuts_help_open());
        assert!(!v.is_settings_open());

        let v0 = v.messages_version;
        v.open_overlay(ActiveOverlay::MessageMenu(MessageMenuState {
            message: MessageId(7),
            picks_reminder_time: false,
        }));
        assert_ne!(v.messages_version, v0);
        let v1 = v.messages_version;
        v.open_overlay(ActiveOverlay::ChannelMenu(ChannelId(3)));
        assert_ne!(v.messages_version, v1);
        assert_eq!(v.channel_menu(), Some(ChannelId(3)));
        assert_eq!(v.message_menu(), None);
    }

    #[test]
    fn clear_account_overlays_keeps_global_overlays_and_drops_account_scoped_ones() {
        let mut v = PiluzViewState::default();
        v.open_settings();
        v.clear_account_overlays();
        assert!(v.is_settings_open());

        v.open_overlay(ActiveOverlay::OrgSwitcher);
        v.clear_account_overlays();
        assert!(v.is_org_switcher_open());

        v.open_overlay(ActiveOverlay::DmPicker(DmPickerState::new()));
        v.clear_account_overlays();
        assert!(v.overlay.is_none());
    }
}

#[cfg(test)]
mod redaction_tests {
    use super::*;

    #[test]
    fn debug_of_the_image_viewer_names_no_upload() {
        let overlay = ActiveOverlay::ImageViewer(ImageViewerState {
            preview: "secret-preview".to_owned(),
            full: "secret-full".to_owned(),
            alt: "secret-alt".to_owned(),
            dimensions: None,
        });
        let shown = format!("{overlay:?}");
        assert!(!shown.contains("secret"), "{shown}");
    }
}
