//! User-chosen application preferences shared between storage (`zstore`), UI (`zui`), and host (`app`).

use serde::{Deserialize, Serialize};

/// Narrowest sidebar or Inbox Direct Message list width, in points.
pub const PANE_MIN_WIDTH: f32 = 180.0;
/// Widest sidebar or Inbox Direct Message list width, in points.
pub const PANE_MAX_WIDTH: f32 = 480.0;
/// Default UI font size percentage.
pub const FONT_SIZE_DEFAULT: u16 = 100;
/// Smallest UI font size percentage.
pub const FONT_SIZE_MIN: u16 = 80;
/// Largest UI font size percentage.
pub const FONT_SIZE_MAX: u16 = 150;
/// Step size when adjusting UI font size via keyboard or buttons.
pub const FONT_SIZE_STEP: u16 = 5;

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

/// Preferences chosen by the user that apply across every Account and window.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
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
    /// The chosen system font family name. `None` uses the default font.
    pub font_family: Option<String>,
    /// Whether Enter inserts a newline in the inline message edit box.
    pub edit_enter_adds_line: bool,
    pub update_mode: UpdateMode,
    pub update_frequency: UpdateFrequency,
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

    /// Clamps a font size percentage into `[FONT_SIZE_MIN, FONT_SIZE_MAX]`.
    pub fn clamp_font_size(percent: u16) -> u16 {
        percent.clamp(FONT_SIZE_MIN, FONT_SIZE_MAX)
    }

    /// Normalizes a chosen font size percentage (`None` for the default 100%).
    pub fn normalized_font_size(percent: u16) -> Option<u16> {
        let clamped = Self::clamp_font_size(percent);
        (clamped != FONT_SIZE_DEFAULT).then_some(clamped)
    }

    /// Normalizes a chosen font family name (`None` when blank).
    pub fn normalized_font_family(family: Option<String>) -> Option<String> {
        family
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    }
}
