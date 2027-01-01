//! User-chosen application preferences shared between storage (`zstore`), UI (`zui`), and host (`app`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{AccountId, ChannelId};

/// Narrowest sidebar or Inbox Direct Message list width, in points.
pub const PANE_MIN_WIDTH: f32 = 180.0;
/// Widest sidebar or Inbox Direct Message list width, in points.
pub const PANE_MAX_WIDTH: f32 = 480.0;
/// Narrowest Topic name column width in the compact Channel view, in points.
pub const COMPACT_TOPIC_NAME_MIN_WIDTH: f32 = 80.0;
/// Widest Topic name column width in the compact Channel view, in points.
pub const COMPACT_TOPIC_NAME_MAX_WIDTH: f32 = 480.0;
/// Default Topic name column width in the compact Channel view, in points.
pub const COMPACT_TOPIC_NAME_DEFAULT: f32 = 220.0;
/// Default UI font size percentage.
pub const FONT_SIZE_DEFAULT: u16 = 100;
/// Smallest UI font size percentage.
pub const FONT_SIZE_MIN: u16 = 80;
/// Largest UI font size percentage.
pub const FONT_SIZE_MAX: u16 = 150;
/// Step size when adjusting UI font size via keyboard or buttons.
pub const FONT_SIZE_STEP: u16 = 5;
/// Default sidebar section heading font size in points.
pub const SIDEBAR_SECTION_FONT_SIZE_DEFAULT: u16 = 13;
/// Smallest sidebar section heading font size in points.
pub const SIDEBAR_SECTION_FONT_SIZE_MIN: u16 = 11;
/// Largest sidebar section heading font size in points.
pub const SIDEBAR_SECTION_FONT_SIZE_MAX: u16 = 20;
/// Step size when adjusting sidebar section heading font size via buttons.
pub const SIDEBAR_SECTION_FONT_SIZE_STEP: u16 = 1;

/// Who looks for new releases.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateMode {
    /// Piluz, as often as [`UpdateFrequency`] says.
    #[default]
    Automatic,
    /// Only the user, with "Check for updates".
    Manual,
}

/// How often [`UpdateMode::Automatic`] looks for a release.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateFrequency {
    #[default]
    OneDay,
    ThreeDays,
    SevenDays,
}

impl UpdateFrequency {
    /// The time between two checks, in seconds.
    pub fn interval_secs(self) -> i64 {
        const DAY: i64 = 24 * 60 * 60;
        match self {
            Self::OneDay => DAY,
            Self::ThreeDays => 3 * DAY,
            Self::SevenDays => 7 * DAY,
        }
    }
}

/// Light, dark, or system-matched appearance polarity.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    /// Always use the dark variant of the active theme.
    #[default]
    Dark,
    /// Always use the light variant of the active theme.
    Light,
    /// Follow the operating system's light or dark appearance.
    System,
}

impl ThemeMode {
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];
}

/// Built-in color theme preset. Every preset ships both a dark and a light palette.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreset {
    /// Piluz's signature cool slate (dark) and crisp neutral (light).
    #[default]
    Default,
    /// Warm espresso (dark) and editorial cream (light).
    Paper,
    /// Deep pine slate (dark) and soft botanical sage (light).
    Grove,
    /// Deep navy (dark) and coastal sky (light).
    Ocean,
    /// Obsidian bronze (dark) and sunlit linen (light).
    Ember,
    /// Midnight indigo (dark) and soft lavender (light).
    Iris,
}

impl ThemePreset {
    pub const ALL: [Self; 6] = [
        Self::Default,
        Self::Paper,
        Self::Grove,
        Self::Ocean,
        Self::Ember,
        Self::Iris,
    ];
}

/// Window background personalization style.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundStyle {
    /// Solid theme surfaces with no wallpaper.
    #[default]
    None,
    /// Subtle repeating dot pattern tinted to the active theme.
    Dots,
    /// Subtle repeating grid pattern tinted to the active theme.
    Grid,
    /// Soft multi-tone ambient gradient derived from the active theme.
    Mesh,
    /// User-chosen local image stored in `<data_dir>/background.img`.
    Custom,
}

impl BackgroundStyle {
    pub const ALL: [Self; 5] = [Self::None, Self::Dots, Self::Grid, Self::Mesh, Self::Custom];

    /// Whether this background style currently renders a wallpaper behind panes.
    pub const fn is_active(self, has_custom_image: bool) -> bool {
        match self {
            Self::None => false,
            Self::Custom => has_custom_image,
            Self::Dots | Self::Grid | Self::Mesh => true,
        }
    }
}

/// Why a custom window background image could not be loaded or saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundError {
    Unreadable,
    TooLarge,
    Unsupported,
    DecodeFailed,
    SaveFailed,
}

/// How strongly the background shows through translucent panes while keeping text readable.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundStrength {
    /// Very faint background behind high-opacity surfaces.
    Subtle,
    /// Balanced translucency with clear contrast.
    #[default]
    Balanced,
    /// Stronger background visibility with tinted frosted surfaces.
    Vivid,
}

impl BackgroundStrength {
    pub const ALL: [Self; 3] = [Self::Subtle, Self::Balanced, Self::Vivid];
}

/// How a Channel's color is shown in the sidebar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelIndicatorStyle {
    /// Show only the Channel name, without its color.
    #[default]
    Plain,
    /// Show a colored dot beside the Channel name.
    Dot,
    /// Show a colored rounded square beside the Channel name.
    Square,
    /// Omit the dot and tint the Channel name in the Channel's color.
    ColoredName,
    /// Draw the Channel and its Topics on a card tinted in the Channel's color.
    Card,
}

impl ChannelIndicatorStyle {
    pub const ALL: [Self; 5] = [
        Self::Plain,
        Self::Dot,
        Self::Square,
        Self::ColoredName,
        Self::Card,
    ];
}

/// The shape drawn before one Channel's name in the sidebar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelMarker {
    /// Whatever [`ChannelIndicatorStyle`] draws. Never saved.
    #[default]
    Default,
    Dot,
    Square,
    Diamond,
    Hash,
    /// No shape, whatever the [`ChannelIndicatorStyle`].
    None,
}

impl ChannelMarker {
    pub const ALL: [Self; 6] = [
        Self::Default,
        Self::Dot,
        Self::Square,
        Self::Diamond,
        Self::Hash,
        Self::None,
    ];
}

/// Built-in local character portrait for users without an uploaded profile picture.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AvatarCharacter {
    /// No character portrait; fall back to the default avatar or initials.
    #[default]
    Initials,
    Robot,
    Cat,
    Owl,
    Fox,
    Ghost,
    Astronaut,
    Penguin,
    Bear,
    Octopus,
    Sprout,
}

impl AvatarCharacter {
    /// The ten selectable character portraits, excluding [`Self::Initials`].
    pub const CHARACTERS: [Self; 10] = [
        Self::Robot,
        Self::Cat,
        Self::Owl,
        Self::Fox,
        Self::Ghost,
        Self::Astronaut,
        Self::Penguin,
        Self::Bear,
        Self::Octopus,
        Self::Sprout,
    ];

    /// All options, starting with [`Self::Initials`].
    pub const ALL: [Self; 11] = [
        Self::Initials,
        Self::Robot,
        Self::Cat,
        Self::Owl,
        Self::Fox,
        Self::Ghost,
        Self::Astronaut,
        Self::Penguin,
        Self::Bear,
        Self::Octopus,
        Self::Sprout,
    ];
}

/// Curated high-contrast background color for a local [`PresetAvatar`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AvatarColor {
    #[default]
    Indigo,
    Berry,
    Teal,
    Amber,
    Ocean,
    Plum,
    Forest,
    Coral,
}

impl AvatarColor {
    pub const ALL: [Self; 8] = [
        Self::Indigo,
        Self::Berry,
        Self::Teal,
        Self::Amber,
        Self::Ocean,
        Self::Plum,
        Self::Forest,
        Self::Coral,
    ];
}

/// Frame shape for a local [`PresetAvatar`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AvatarShape {
    #[default]
    Circle,
    RoundedSquare,
}

impl AvatarShape {
    pub const ALL: [Self; 2] = [Self::Circle, Self::RoundedSquare];
}

/// Local character avatar customization for one Account when no custom photo is uploaded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PresetAvatar {
    #[serde(default)]
    pub character: AvatarCharacter,
    #[serde(default)]
    pub color: AvatarColor,
    #[serde(default)]
    pub shape: AvatarShape,
}

impl PresetAvatar {
    /// Returns `Some(self)` when a character portrait is selected, or `None` for
    /// [`AvatarCharacter::Initials`] (which resets to default behavior).
    pub const fn normalized(self) -> Option<Self> {
        match self.character {
            AvatarCharacter::Initials => None,
            _ => Some(self),
        }
    }
}

/// Normalizes a `#rrggbb` hex color string to lowercase `#rrggbb`. Returns `None` for any other
/// input.
pub fn normalize_hex_color(value: &str) -> Option<String> {
    let hex = value.trim().strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(format!("#{}", hex.to_ascii_lowercase()))
}

/// Preferences chosen by the user that apply across every Account and window.
///
/// `Debug` prints `has_download_dir` in place of the folder path.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct UserPreferences {
    /// Show no desktop notifications, whatever the Account.
    pub notifications_muted: bool,
    /// The language of the interface. `None` follows the system.
    pub locale: Option<String>,
    /// The sidebar's width in points. `None` is the default width.
    pub sidebar_width: Option<u16>,
    /// The width in points of the Inbox's list beside the open Direct Message. `None` is the
    /// default width.
    pub dm_list_width: Option<u16>,
    /// The UI font size as a percentage (`None` means [`FONT_SIZE_DEFAULT`], 100%).
    pub font_size_percent: Option<u16>,
    /// The sidebar section heading font size in points (`None` means
    /// [`SIDEBAR_SECTION_FONT_SIZE_DEFAULT`], 13 pt).
    pub sidebar_section_font_size: Option<u16>,
    /// The chosen system font family name. `None` uses the default font.
    pub font_family: Option<String>,
    /// Whether Enter inserts a newline in the inline message edit box.
    pub edit_enter_adds_line: bool,
    /// Light, dark, or system-matched appearance polarity.
    pub theme_mode: ThemeMode,
    /// Built-in color palette preset.
    pub theme_preset: ThemePreset,
    /// Window background wallpaper or pattern style.
    pub background: BackgroundStyle,
    /// How strongly the background shows through panes.
    pub background_strength: BackgroundStrength,
    /// How each Channel's color is shown in the sidebar.
    pub channel_indicator_style: ChannelIndicatorStyle,
    /// Optional local representative emoji per Channel, keyed by `"{account_id}:{channel_id}"`.
    pub channel_emojis: BTreeMap<String, String>,
    /// Optional local marker shape per Channel, with the keys of [`Self::channel_emojis`]. A
    /// Channel has a shape or an emoji, not both.
    pub channel_markers: BTreeMap<String, ChannelMarker>,
    /// Optional local preset character avatar per Account, keyed by the `AccountId` string.
    pub default_avatars: BTreeMap<String, PresetAvatar>,
    /// Whether the view of a Channel lists each Topic on one line, without its first message.
    pub compact_topics: bool,
    /// The width in points of the Topic name column in the compact Channel view. `None` is the
    /// default width.
    pub compact_topic_name_width: Option<u16>,
    pub update_mode: UpdateMode,
    pub update_frequency: UpdateFrequency,
    /// Custom directory where downloaded files are saved. `None` uses the OS Downloads folder.
    pub download_dir: Option<String>,
}

impl std::fmt::Debug for UserPreferences {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserPreferences")
            .field("notifications_muted", &self.notifications_muted)
            .field("locale", &self.locale)
            .field("sidebar_width", &self.sidebar_width)
            .field("dm_list_width", &self.dm_list_width)
            .field("font_size_percent", &self.font_size_percent)
            .field("font_family", &self.font_family)
            .field("edit_enter_adds_line", &self.edit_enter_adds_line)
            .field("theme_mode", &self.theme_mode)
            .field("theme_preset", &self.theme_preset)
            .field("background", &self.background)
            .field("background_strength", &self.background_strength)
            .field("compact_topics", &self.compact_topics)
            .field("compact_topic_name_width", &self.compact_topic_name_width)
            .field("update_mode", &self.update_mode)
            .field("update_frequency", &self.update_frequency)
            .field("preset_avatar_count", &self.default_avatars.len())
            .field("has_download_dir", &self.download_dir.is_some())
            .finish()
    }
}

impl UserPreferences {
    /// Whether Piluz checks for updates on its own schedule.
    pub fn automatic_updates(&self) -> bool {
        self.update_mode == UpdateMode::Automatic
    }

    /// Clamps a saved pane width into `[PANE_MIN_WIDTH, PANE_MAX_WIDTH]`.
    pub fn clamp_pane_width(width: u16) -> f32 {
        f32::from(width).clamp(PANE_MIN_WIDTH, PANE_MAX_WIDTH)
    }

    /// Clamps a saved compact Topic name column width into
    /// `[COMPACT_TOPIC_NAME_MIN_WIDTH, COMPACT_TOPIC_NAME_MAX_WIDTH]`.
    pub fn clamp_compact_topic_name_width(width: u16) -> f32 {
        f32::from(width).clamp(COMPACT_TOPIC_NAME_MIN_WIDTH, COMPACT_TOPIC_NAME_MAX_WIDTH)
    }

    /// Clamps a font size percentage into `[FONT_SIZE_MIN, FONT_SIZE_MAX]`.
    pub fn clamp_font_size(percent: u16) -> u16 {
        percent.clamp(FONT_SIZE_MIN, FONT_SIZE_MAX)
    }

    /// Normalizes a chosen font size percentage (`None` for the default 100%).
    pub fn normalized_font_size(percent: u16) -> Option<u16> {
        let clamped = Self::clamp_font_size(percent);
        (clamped != FONT_SIZE_DEFAULT).then_some(clamped)
    }

    /// Clamps a sidebar section heading font size into
    /// `[SIDEBAR_SECTION_FONT_SIZE_MIN, SIDEBAR_SECTION_FONT_SIZE_MAX]`.
    pub fn clamp_sidebar_section_font_size(size: u16) -> u16 {
        size.clamp(SIDEBAR_SECTION_FONT_SIZE_MIN, SIDEBAR_SECTION_FONT_SIZE_MAX)
    }

    /// Normalizes a chosen sidebar section heading font size (`None` for the default 13 pt).
    pub fn normalized_sidebar_section_font_size(size: u16) -> Option<u16> {
        let clamped = Self::clamp_sidebar_section_font_size(size);
        (clamped != SIDEBAR_SECTION_FONT_SIZE_DEFAULT).then_some(clamped)
    }

    /// Normalizes a chosen font family name (`None` when blank).
    pub fn normalized_font_family(family: Option<String>) -> Option<String> {
        family
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    }

    /// Normalizes a chosen download directory path (`None` when all-blank; preserves valid
    /// leading/trailing whitespace on real directory names).
    pub fn normalized_download_dir(dir: Option<String>) -> Option<String> {
        dir.filter(|s| !s.trim().is_empty())
    }

    /// Composite persistence key for a Channel's local emoji or marker shape.
    pub fn channel_key(account_id: &AccountId, channel_id: ChannelId) -> String {
        format!("{}:{}", account_id.0, channel_id.0)
    }

    /// Normalizes a chosen Channel representative emoji (`None` when empty or invalid).
    pub fn normalized_channel_emoji(emoji: Option<String>) -> Option<String> {
        let trimmed = emoji?.trim().to_owned();
        if trimmed.is_empty() || trimmed.len() > 32 || trimmed.chars().any(char::is_control) {
            return None;
        }
        Some(trimmed)
    }

    /// Returns the local representative emoji chosen for `channel_id` in `account_id`, if any.
    pub fn channel_emoji(&self, account_id: &AccountId, channel_id: ChannelId) -> Option<&str> {
        let key = Self::channel_key(account_id, channel_id);
        self.channel_emojis.get(&key).map(String::as_str)
    }

    /// Sets or clears the local representative emoji for `channel_id` in `account_id`. An emoji
    /// takes the place of a marker shape.
    pub fn set_channel_emoji(
        &mut self,
        account_id: &AccountId,
        channel_id: ChannelId,
        emoji: Option<String>,
    ) {
        let key = Self::channel_key(account_id, channel_id);
        match Self::normalized_channel_emoji(emoji) {
            Some(value) => {
                self.channel_markers.remove(&key);
                self.channel_emojis.insert(key, value);
            }
            None => {
                self.channel_emojis.remove(&key);
            }
        }
    }

    /// Returns the local marker shape chosen for `channel_id` in `account_id`.
    pub fn channel_marker(&self, account_id: &AccountId, channel_id: ChannelId) -> ChannelMarker {
        let key = Self::channel_key(account_id, channel_id);
        self.channel_markers.get(&key).copied().unwrap_or_default()
    }

    /// Sets the local marker shape for `channel_id` in `account_id`, in place of its emoji.
    /// [`ChannelMarker::Default`] leaves no entry.
    pub fn set_channel_marker(
        &mut self,
        account_id: &AccountId,
        channel_id: ChannelId,
        marker: ChannelMarker,
    ) {
        let key = Self::channel_key(account_id, channel_id);
        self.channel_emojis.remove(&key);
        if marker == ChannelMarker::Default {
            self.channel_markers.remove(&key);
        } else {
            self.channel_markers.insert(key, marker);
        }
    }

    /// Removes the saved emojis and marker shapes of the Channels of `account_id`.
    /// Returns `true` if any entry was removed.
    pub fn remove_account_channel_markers(&mut self, account_id: &AccountId) -> bool {
        let prefix = format!("{}:", account_id.0);
        let before = self.channel_emojis.len() + self.channel_markers.len();
        self.channel_emojis.retain(|k, _| !k.starts_with(&prefix));
        self.channel_markers.retain(|k, _| !k.starts_with(&prefix));
        self.channel_emojis.len() + self.channel_markers.len() != before
    }

    /// Returns the local preset character avatar chosen for `account_id`, if any.
    pub fn default_avatar(&self, account_id: &AccountId) -> Option<PresetAvatar> {
        self.default_avatars
            .get(&account_id.0)
            .copied()
            .and_then(PresetAvatar::normalized)
    }

    /// Sets or clears the local preset character avatar for `account_id`.
    /// Passing `None` or [`AvatarCharacter::Initials`] clears the preset.
    pub fn set_default_avatar(&mut self, account_id: &AccountId, preset: Option<PresetAvatar>) {
        match preset.and_then(PresetAvatar::normalized) {
            Some(value) => {
                self.default_avatars.insert(account_id.0.clone(), value);
            }
            None => {
                self.default_avatars.remove(&account_id.0);
            }
        }
    }

    /// Removes any saved local preset avatar belonging to `account_id`.
    /// Returns `true` if an entry was removed.
    pub fn remove_account_default_avatar(&mut self, account_id: &AccountId) -> bool {
        self.default_avatars.remove(&account_id.0).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_dir_normalization_and_debug_redaction() {
        assert_eq!(UserPreferences::normalized_download_dir(None), None);
        assert_eq!(
            UserPreferences::normalized_download_dir(Some("   \t ".to_owned())),
            None
        );
        assert_eq!(
            UserPreferences::normalized_download_dir(Some(" /tmp/ spaced ".to_owned())),
            Some(" /tmp/ spaced ".to_owned())
        );

        let prefs = UserPreferences {
            download_dir: Some("/home/secret-user/Downloads".to_owned()),
            ..UserPreferences::default()
        };
        let dbg = format!("{prefs:?}");
        assert!(dbg.contains("has_download_dir: true"), "{dbg}");
        assert!(!dbg.contains("secret-user"), "{dbg}");
    }

    #[test]
    fn a_channel_has_a_marker_shape_or_an_emoji() {
        let (one, two) = (
            AccountId("acct-1".to_owned()),
            AccountId("acct-2".to_owned()),
        );
        let id = ChannelId(7);
        let mut prefs = UserPreferences::default();
        assert_eq!(prefs.channel_indicator_style, ChannelIndicatorStyle::Plain);
        assert_eq!(prefs.channel_marker(&one, id), ChannelMarker::Default);

        prefs.set_channel_marker(&one, id, ChannelMarker::Square);
        prefs.set_channel_marker(&two, id, ChannelMarker::None);
        assert_eq!(prefs.channel_marker(&one, id), ChannelMarker::Square);
        prefs.set_channel_emoji(&one, id, Some("🚀".to_owned()));
        assert_eq!(prefs.channel_marker(&one, id), ChannelMarker::Default);
        prefs.set_channel_marker(&one, id, ChannelMarker::Hash);
        assert_eq!(prefs.channel_emoji(&one, id), None);
        // Clearing an emoji that is not there leaves the shape.
        prefs.set_channel_emoji(&one, id, None);
        assert_eq!(prefs.channel_marker(&one, id), ChannelMarker::Hash);

        prefs.set_channel_marker(&one, id, ChannelMarker::Default);
        assert_eq!(prefs.channel_markers.len(), 1, "the default is not kept");
        prefs.set_channel_marker(&one, id, ChannelMarker::Dot);
        prefs.set_channel_emoji(&one, ChannelId(8), Some("🏠".to_owned()));
        assert!(prefs.remove_account_channel_markers(&one));
        assert!(!prefs.remove_account_channel_markers(&one));
        assert!(prefs.channel_emojis.is_empty());
        assert_eq!(prefs.channel_marker(&two, id), ChannelMarker::None);
    }

    #[test]
    fn sidebar_section_font_size_clamps_and_normalizes() {
        assert_eq!(UserPreferences::clamp_sidebar_section_font_size(99), 20);
        assert_eq!(UserPreferences::clamp_sidebar_section_font_size(1), 11);
        assert_eq!(
            UserPreferences::normalized_sidebar_section_font_size(13),
            None
        );
        assert_eq!(
            UserPreferences::normalized_sidebar_section_font_size(99),
            Some(20)
        );
        assert_eq!(
            UserPreferences::normalized_sidebar_section_font_size(1),
            Some(11)
        );
    }

    #[test]
    fn preset_avatar_defaults_normalization_and_account_cleanup() {
        let def = PresetAvatar::default();
        assert_eq!(def.character, AvatarCharacter::Initials);
        assert_eq!(def.color, AvatarColor::Indigo);
        assert_eq!(def.shape, AvatarShape::Circle);
        assert_eq!(def.normalized(), None);
        assert_eq!(AvatarCharacter::CHARACTERS.len(), 10);
        assert_eq!(AvatarColor::ALL.len(), 8);

        let robot = PresetAvatar {
            character: AvatarCharacter::Robot,
            color: AvatarColor::Teal,
            shape: AvatarShape::RoundedSquare,
        };
        assert_eq!(robot.normalized(), Some(robot));

        let a1 = AccountId("secret-acct-1".to_owned());
        let a2 = AccountId("secret-acct-2".to_owned());
        let mut prefs = UserPreferences::default();
        assert_eq!(prefs.default_avatar(&a1), None);

        prefs.set_default_avatar(&a1, Some(robot));
        prefs.set_default_avatar(
            &a2,
            Some(PresetAvatar {
                character: AvatarCharacter::Fox,
                color: AvatarColor::Coral,
                shape: AvatarShape::Circle,
            }),
        );
        assert_eq!(prefs.default_avatar(&a1), Some(robot));

        // Debug output is privacy-safe: counts entries without exposing Account IDs.
        let dbg = format!("{prefs:?}");
        assert!(dbg.contains("preset_avatar_count: 2"), "{dbg}");
        assert!(!dbg.contains("secret-acct-1"), "{dbg}");
        assert!(!dbg.contains("secret-acct-2"), "{dbg}");

        // Setting Initials clears the preset.
        prefs.set_default_avatar(
            &a1,
            Some(PresetAvatar {
                character: AvatarCharacter::Initials,
                color: AvatarColor::Teal,
                shape: AvatarShape::RoundedSquare,
            }),
        );
        assert_eq!(prefs.default_avatar(&a1), None);
        assert!(!prefs.default_avatars.contains_key(&a1.0));

        // Removing an Account cleans up its preset avatar.
        assert!(!prefs.remove_account_default_avatar(&a1));
        assert!(prefs.remove_account_default_avatar(&a2));
        assert_eq!(prefs.default_avatar(&a2), None);
        assert!(prefs.default_avatars.is_empty());
    }
}
