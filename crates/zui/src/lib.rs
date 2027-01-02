//! Rune views for Piluz.
//!
//! The views read a [`PiluzViewState`], a display projection of [`zmodel::AppState`] that holds
//! no network clients, database handles, or secrets beyond the login form's own fields. User
//! intents are queued for `app` to drain: [`UiAction`]s for the reducer, a
//! [`LoginSubmission`], URLs to open, and files to upload ([`PendingUpload`]).
//!
//! [`view`] is generic over [`HasViewState`], so `app` can run it on `PiluzViewState` directly
//! or on a host type that owns one.

mod autocomplete;
mod background;
mod brand;
#[cfg(test)]
mod calm_ui_tests;
mod channel_browser;
mod channel_filter;
mod channel_list;
mod channel_view;
#[cfg(test)]
mod channel_view_tests;
mod composer;
mod default_avatars;
#[cfg(any(debug_assertions, test, feature = "scenes"))]
mod demo;
mod dm_inbox;
mod dm_picker;
mod emoji;
mod fold;
mod forward;
mod i18n;
mod icons;
mod image_viewer;
mod inline_math;
mod intent;
mod login;
mod mcp_status;
mod media;
mod menu;
mod message_menu;
mod org_switcher;
mod overlay;
mod own_status;
#[cfg(test)]
mod own_status_tests;
mod pane_resize;
mod profile;
mod render_doc;
#[cfg(test)]
mod review_fix_tests;
mod settings;
mod settings_resize;
#[cfg(test)]
mod settings_resize_tests;
mod shortcuts;
mod sso_icons;
mod state;
mod theme;
mod view;
mod virtual_views;
mod widget;

#[cfg(test)]
mod a11y_tests;
#[cfg(test)]
mod all_org_search_tests;
#[cfg(test)]
mod daily_driver_tests;
#[cfg(test)]
mod dm_inbox_tests;
#[cfg(test)]
mod dm_picker_tests;
#[cfg(test)]
mod drafts_tests;
#[cfg(test)]
mod i18n_tests;
#[cfg(test)]
mod inline_math_tests;
#[cfg(test)]
mod layout_matrix_tests;
#[cfg(test)]
mod layout_tests;
#[cfg(test)]
mod mcp_status_tests;
#[cfg(test)]
mod message_menu_tests;
#[cfg(test)]
mod names_tests;
#[cfg(test)]
mod pane_resize_tests;
#[cfg(test)]
mod polish_tests;
#[cfg(test)]
mod profile_tests;
#[cfg(test)]
mod quick_keys_tests;
#[cfg(test)]
mod remove_org_tests;
#[cfg(test)]
mod scroll_tests;
#[cfg(test)]
mod sidebar_channels_tests;
#[cfg(test)]
mod sign_in_tests;
#[cfg(test)]
mod sso_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod view_switch_tests;

pub use autocomplete::{
    AutocompleteSources, Suggestion, Trigger, TriggerKind, WILDCARDS, apply_suggestion,
    clamp_to_boundary, detect_trigger, replace_range, suggestions,
};
pub use channel_browser::{BrowseChannelRow, ChannelBrowserState};
pub use composer::{
    AUTOCOMPLETE_LIMIT, AutocompleteState, ComposerMode, ComposerState, EMOJI_PICKER_LIMIT,
    EditBoxState, EmojiPickerState, EmojiPickerTarget, PendingUpload,
};
#[cfg(any(debug_assertions, test, feature = "scenes"))]
pub use demo::{
    DEMO_REALM, DEMO_WRITE_DRAFT, demo_app_state, demo_channel_view_app_state,
    demo_channels_app_state, demo_daily_driver_app_state, demo_dm_inbox_app_state,
    demo_live_app_state, demo_rtl_app_state, demo_write_app_state,
};
pub use dm_picker::{DM_PICKER_LIMIT, DmPickerState, DmPickerUser};
pub use emoji::{CustomEmojiEntry, EmojiEntry, UNICODE_EMOJI, UnicodeEmoji, search_emoji};
pub use forward::ForwardState;
pub use i18n::{DEFAULT_LOCALE, negotiate_locale, resolve_locale, supported_locales};
pub use intent::{FrameCommands, HostIntent, SsoIntent, UpdateIntent};
pub use mcp_status::{
    McpBarVariant, McpClientStatus, McpCopyTarget, McpPanelState, McpSetupClient,
};
pub use media::{
    MEDIA_BYTE_CAP, MEDIA_DIMENSIONS_CAP, MediaPlaceholder, MediaSlot, ViewMediaStore,
};
pub use message_menu::MessageMenuState;
pub use overlay::{
    ActiveOverlay, ChannelCustomizeState, ImageViewerState, SettingsMenu, SettingsOverlay,
};
pub use profile::ProfileView;
pub use rune_i18n::TimeZone;
pub use rune_kit::math::Client as MathClient;
pub use settings::{SettingsChange, offers_language};
pub use state::{
    AvatarCharacter, AvatarColor, AvatarShape, BackgroundError, BackgroundStrength,
    BackgroundStyle, CachedOrgs, ChannelIndicatorStyle, ChannelMarker, ChannelRow,
    ChannelTopicFilterState, ChannelTopicRow, ConversationView, DM_INBOX_PAGE, DM_INBOX_PEOPLE_CAP,
    DM_INBOX_PREVIEW, DM_INBOX_RECENT_AVATAR_CAP, DmRow, DownloadNotice, DraftRow,
    FONT_SIZE_DEFAULT, FONT_SIZE_MAX, FONT_SIZE_MIN, HasViewState, HitOrigin, LoginFormState,
    LoginSubmission, MESSAGE_LIST, MessageRow, OrgRailItem, OutboxRow, OutboxStatus,
    PendingSsoCheck, PendingSsoStart, PersonRow, PiluzViewState, PresetAvatar, ReactionPill,
    ReadingPlace, RowStart, SIDEBAR_PEOPLE_CAP, SIDEBAR_PEOPLE_PREVIEW,
    SIDEBAR_SECTION_FONT_SIZE_DEFAULT, SIDEBAR_SECTION_FONT_SIZE_MAX,
    SIDEBAR_SECTION_FONT_SIZE_MIN, SIDEBAR_TOPIC_CAP, SIDEBAR_TOPIC_PREVIEW, SharedWindowState,
    SidebarView, SignInPrompt, SignInReason, SsoMethodItem, StatusView, ThemeMode, ThemePreset,
    TopicRow, UnreadRow, UpdateCheck, UpdateFrequency, UpdateInstall, UpdateMode, UpdateNotice,
    UpdateProgress, UpdateStep, UrlSchemeAction, UserPreferences, ZulipSchemeView,
    normalize_server_url,
};
pub use theme::{PANE_MAX_WIDTH, PANE_MIN_WIDTH};
pub use view::view;
pub use zmodel::UiAction;
