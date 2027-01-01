//! Settings of the app as a whole, `<data_dir>/settings.json`.

use std::collections::BTreeMap;
use std::path::Path;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use zmodel::{AccountId, ActiveView, ChannelId, ConversationKey, MessageId};
pub use zmodel::{
    AvatarCharacter, AvatarColor, AvatarShape, BackgroundStrength, BackgroundStyle,
    ChannelIndicatorStyle, ChannelMarker, PresetAvatar, ThemeMode, ThemePreset, UpdateFrequency,
    UpdateMode, UserPreferences,
};

use crate::{StoreError, private};

/// A view that is opened again at the next start. Searches are not: their text is the user's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SavedView {
    Conversation(ConversationKey),
    Inbox,
    CombinedFeed,
    Unread,
    Starred,
    Mentions,
    /// Newer than 0.12.2, which reads a place with it as no place at all.
    Channel(ChannelId),
}

impl SavedView {
    /// `None` for a search.
    pub fn of(view: &ActiveView) -> Option<Self> {
        Some(match view {
            ActiveView::Conversation(conv)
            | ActiveView::Inbox {
                selected: Some(conv),
            } => Self::Conversation(conv.clone()),
            ActiveView::Inbox { selected: None } => Self::Inbox,
            ActiveView::CombinedFeed => Self::CombinedFeed,
            ActiveView::Unread => Self::Unread,
            ActiveView::Starred => Self::Starred,
            ActiveView::Mentions => Self::Mentions,
            ActiveView::Channel(id) => Self::Channel(*id),
            ActiveView::Drafts
            | ActiveView::Search { .. }
            | ActiveView::AllOrganizationsSearch { .. } => return None,
        })
    }
}

impl From<SavedView> for ActiveView {
    fn from(view: SavedView) -> Self {
        match view {
            SavedView::Conversation(conv) => Self::for_conversation(conv),
            SavedView::Inbox => Self::Inbox { selected: None },
            SavedView::CombinedFeed => Self::CombinedFeed,
            SavedView::Unread => Self::Unread,
            SavedView::Starred => Self::Starred,
            SavedView::Mentions => Self::Mentions,
            SavedView::Channel(id) => Self::Channel(id),
        }
    }
}

/// Where the user was when Piluz quit. Holds IDs and a Topic name, never message text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedPlace {
    pub account: AccountId,
    /// `None` opens what the Account shows by itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<SavedView>,
    /// The message at the top of the list. `None` while the newest one was on screen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_message: Option<MessageId>,
    /// The message `j` and `k` had moved to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_message: Option<MessageId>,
}

/// Reads a value that this version does not understand as the default. A later version can write
/// one, and it must not cost the user the other settings.
fn or_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + DeserializeOwned,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(T::deserialize(value).unwrap_or_default())
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// Settings that belong to no Account. A setting that is missing from the file has its default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppSettings {
    /// User-chosen preferences, serialized flat at the root of `settings.json`.
    pub prefs: UserPreferences,
    /// When a check last got an answer, in Unix seconds.
    pub last_update_check_unix: Option<i64>,
    pub last_place: Option<SavedPlace>,
}

/// Flat JSON wire representation of [`AppSettings`], keeping `settings.json` byte-compatible
/// across rollbacks while logging and ignoring invalid individual fields.
#[derive(Default, Serialize, Deserialize)]
struct RawAppSettings {
    #[serde(default)]
    notifications_muted: bool,
    #[serde(
        default,
        deserialize_with = "locale_or_default",
        skip_serializing_if = "Option::is_none"
    )]
    locale: Option<String>,
    #[serde(
        default,
        deserialize_with = "sidebar_width_or_default",
        skip_serializing_if = "Option::is_none"
    )]
    sidebar_width: Option<u16>,
    #[serde(
        default,
        deserialize_with = "dm_list_width_or_default",
        skip_serializing_if = "Option::is_none"
    )]
    dm_list_width: Option<u16>,
    #[serde(
        default,
        deserialize_with = "font_size_percent_or_default",
        skip_serializing_if = "Option::is_none"
    )]
    font_size_percent: Option<u16>,
    #[serde(
        default,
        deserialize_with = "sidebar_section_font_size_or_default",
        skip_serializing_if = "Option::is_none"
    )]
    sidebar_section_font_size: Option<u16>,
    #[serde(
        default,
        deserialize_with = "font_family_or_default",
        skip_serializing_if = "Option::is_none"
    )]
    font_family: Option<String>,
    #[serde(default, deserialize_with = "edit_enter_adds_line_or_default")]
    edit_enter_adds_line: bool,
    #[serde(
        default,
        deserialize_with = "or_default",
        skip_serializing_if = "is_default"
    )]
    theme_mode: ThemeMode,
    #[serde(
        default,
        deserialize_with = "or_default",
        skip_serializing_if = "is_default"
    )]
    theme_preset: ThemePreset,
    #[serde(
        default,
        deserialize_with = "or_default",
        skip_serializing_if = "is_default"
    )]
    background: BackgroundStyle,
    #[serde(
        default,
        deserialize_with = "or_default",
        skip_serializing_if = "is_default"
    )]
    background_strength: BackgroundStrength,
    #[serde(
        default,
        deserialize_with = "or_default",
        skip_serializing_if = "is_default"
    )]
    channel_indicator_style: ChannelIndicatorStyle,
    #[serde(
        default,
        deserialize_with = "channel_emojis_or_default",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    channel_emojis: BTreeMap<String, String>,
    #[serde(
        default,
        deserialize_with = "channel_markers_or_default",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    channel_markers: BTreeMap<String, ChannelMarker>,
    #[serde(
        default,
        deserialize_with = "default_avatars_or_default",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    default_avatars: BTreeMap<String, PresetAvatar>,
    #[serde(
        default,
        deserialize_with = "or_default",
        skip_serializing_if = "is_default"
    )]
    compact_topics: bool,
    #[serde(
        default,
        deserialize_with = "compact_topic_name_width_or_default",
        skip_serializing_if = "Option::is_none"
    )]
    compact_topic_name_width: Option<u16>,
    #[serde(default, deserialize_with = "or_default")]
    update_mode: UpdateMode,
    #[serde(default, deserialize_with = "or_default")]
    update_frequency: UpdateFrequency,
    #[serde(
        default,
        deserialize_with = "download_dir_or_default",
        skip_serializing_if = "Option::is_none"
    )]
    download_dir: Option<String>,
    #[serde(
        default,
        deserialize_with = "or_default",
        skip_serializing_if = "Option::is_none"
    )]
    last_update_check_unix: Option<i64>,
    #[serde(
        default,
        deserialize_with = "or_default",
        skip_serializing_if = "Option::is_none"
    )]
    last_place: Option<SavedPlace>,
}

impl Serialize for AppSettings {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let raw = RawAppSettings {
            notifications_muted: self.prefs.notifications_muted,
            locale: self.prefs.locale.clone(),
            sidebar_width: self.prefs.sidebar_width,
            dm_list_width: self.prefs.dm_list_width,
            font_size_percent: self.prefs.font_size_percent,
            sidebar_section_font_size: self.prefs.sidebar_section_font_size,
            font_family: self.prefs.font_family.clone(),
            edit_enter_adds_line: self.prefs.edit_enter_adds_line,
            theme_mode: self.prefs.theme_mode,
            theme_preset: self.prefs.theme_preset,
            background: self.prefs.background,
            background_strength: self.prefs.background_strength,
            channel_indicator_style: self.prefs.channel_indicator_style,
            channel_emojis: self.prefs.channel_emojis.clone(),
            channel_markers: self.prefs.channel_markers.clone(),
            default_avatars: self
                .prefs
                .default_avatars
                .iter()
                .filter_map(|(k, v)| Some((k.clone(), v.normalized()?)))
                .collect(),
            compact_topics: self.prefs.compact_topics,
            compact_topic_name_width: self.prefs.compact_topic_name_width,
            update_mode: self.prefs.update_mode,
            update_frequency: self.prefs.update_frequency,
            download_dir: self.prefs.download_dir.clone(),
            last_update_check_unix: self.last_update_check_unix,
            last_place: self.last_place.clone(),
        };
        raw.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for AppSettings {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = RawAppSettings::deserialize(deserializer)?;
        Ok(Self {
            prefs: UserPreferences {
                notifications_muted: raw.notifications_muted,
                locale: raw.locale,
                sidebar_width: raw.sidebar_width,
                dm_list_width: raw.dm_list_width,
                font_size_percent: raw.font_size_percent,
                sidebar_section_font_size: raw.sidebar_section_font_size,
                font_family: raw.font_family,
                edit_enter_adds_line: raw.edit_enter_adds_line,
                theme_mode: raw.theme_mode,
                theme_preset: raw.theme_preset,
                background: raw.background,
                background_strength: raw.background_strength,
                channel_indicator_style: raw.channel_indicator_style,
                channel_emojis: raw.channel_emojis,
                channel_markers: raw.channel_markers,
                default_avatars: raw.default_avatars,
                compact_topics: raw.compact_topics,
                compact_topic_name_width: raw.compact_topic_name_width,
                update_mode: raw.update_mode,
                update_frequency: raw.update_frequency,
                download_dir: UserPreferences::normalized_download_dir(raw.download_dir),
            },
            last_update_check_unix: raw.last_update_check_unix,
            last_place: raw.last_place,
        })
    }
}

fn locale_or_default<'de, D: Deserializer<'de>>(json: D) -> Result<Option<String>, D::Error> {
    valid_or_default("locale", "system language", json)
}

fn sidebar_width_or_default<'de, D: Deserializer<'de>>(json: D) -> Result<Option<u16>, D::Error> {
    valid_or_default("sidebar_width", "default width", json)
}

fn dm_list_width_or_default<'de, D: Deserializer<'de>>(json: D) -> Result<Option<u16>, D::Error> {
    valid_or_default("dm_list_width", "default width", json)
}

fn compact_topic_name_width_or_default<'de, D: Deserializer<'de>>(
    json: D,
) -> Result<Option<u16>, D::Error> {
    valid_or_default("compact_topic_name_width", "default width", json)
}

fn font_size_percent_or_default<'de, D: Deserializer<'de>>(
    json: D,
) -> Result<Option<u16>, D::Error> {
    valid_or_default("font_size_percent", "100%", json)
}

fn sidebar_section_font_size_or_default<'de, D: Deserializer<'de>>(
    json: D,
) -> Result<Option<u16>, D::Error> {
    valid_or_default("sidebar_section_font_size", "13 pt", json)
}

fn font_family_or_default<'de, D: Deserializer<'de>>(json: D) -> Result<Option<String>, D::Error> {
    valid_or_default("font_family", "default font", json)
}

fn download_dir_or_default<'de, D: Deserializer<'de>>(json: D) -> Result<Option<String>, D::Error> {
    valid_or_default("download_dir", "system default", json)
}

fn edit_enter_adds_line_or_default<'de, D: Deserializer<'de>>(json: D) -> Result<bool, D::Error> {
    valid_or_default("edit_enter_adds_line", "false", json).map(Option::unwrap_or_default)
}

fn channel_emojis_or_default<'de, D: Deserializer<'de>>(
    json: D,
) -> Result<BTreeMap<String, String>, D::Error> {
    channel_map_or_default("channel_emojis", json, |value| {
        UserPreferences::normalized_channel_emoji(Some(value.as_str()?.to_owned()))
    })
}

fn channel_markers_or_default<'de, D: Deserializer<'de>>(
    json: D,
) -> Result<BTreeMap<String, ChannelMarker>, D::Error> {
    channel_map_or_default("channel_markers", json, |value| {
        let marker = ChannelMarker::deserialize(value).ok()?;
        (marker != ChannelMarker::Default).then_some(marker)
    })
}

/// Reads a map with a value per Channel and leaves out the entries `read` does not understand.
fn channel_map_or_default<'de, D: Deserializer<'de>, T>(
    setting: &str,
    json: D,
    read: impl Fn(&serde_json::Value) -> Option<T>,
) -> Result<BTreeMap<String, T>, D::Error> {
    let value = serde_json::Value::deserialize(json)?;
    let Some(map) = value.as_object() else {
        tracing::warn!(setting, %value, used = "empty", "a saved setting is not valid");
        return Ok(BTreeMap::new());
    };
    let mut out = BTreeMap::new();
    for (key, val) in map {
        let valid_key = !key.is_empty() && !key.chars().any(char::is_control);
        match read(val).filter(|_| valid_key) {
            Some(read) => {
                out.insert(key.clone(), read);
            }
            None => tracing::warn!(setting, "ignoring an invalid saved Channel entry"),
        }
    }
    Ok(out)
}

fn default_avatars_or_default<'de, D: Deserializer<'de>>(
    json: D,
) -> Result<BTreeMap<String, PresetAvatar>, D::Error> {
    let value = serde_json::Value::deserialize(json)?;
    let Some(map) = value.as_object() else {
        tracing::warn!(
            setting = "default_avatars",
            used = "empty",
            "a saved setting is not valid"
        );
        return Ok(BTreeMap::new());
    };
    let mut out = BTreeMap::new();
    for (key, val) in map {
        let valid_key = !key.is_empty() && !key.chars().any(char::is_control);
        let Some(obj) = val.as_object().filter(|_| valid_key) else {
            tracing::warn!(
                setting = "default_avatars",
                "ignoring an invalid saved default avatar entry"
            );
            continue;
        };
        let character = obj
            .get("character")
            .and_then(|v| AvatarCharacter::deserialize(v).ok())
            .filter(|c| *c != AvatarCharacter::Initials);
        let Some(character) = character else {
            tracing::warn!(
                setting = "default_avatars",
                "ignoring an unknown or default saved avatar character"
            );
            continue;
        };
        let color = obj
            .get("color")
            .and_then(|v| AvatarColor::deserialize(v).ok())
            .unwrap_or_else(|| {
                if obj.contains_key("color") {
                    tracing::warn!(
                        setting = "default_avatars",
                        "falling back to default avatar color"
                    );
                }
                AvatarColor::default()
            });
        let shape = obj
            .get("shape")
            .and_then(|v| AvatarShape::deserialize(v).ok())
            .unwrap_or_else(|| {
                if obj.contains_key("shape") {
                    tracing::warn!(
                        setting = "default_avatars",
                        "falling back to default avatar shape"
                    );
                }
                AvatarShape::default()
            });
        out.insert(
            key.clone(),
            PresetAvatar {
                character,
                color,
                shape,
            },
        );
    }
    Ok(out)
}

fn valid_or_default<'de, D: Deserializer<'de>, T: DeserializeOwned>(
    setting: &str,
    default: &str,
    json: D,
) -> Result<Option<T>, D::Error> {
    let value = serde_json::Value::deserialize(json)?;
    Ok(Option::deserialize(&value).unwrap_or_else(|_| {
        tracing::warn!(setting, %value, used = default, "a saved setting is not valid");
        None
    }))
}

impl AppSettings {
    pub const FILE_NAME: &'static str = "settings.json";

    /// How many seconds from `now_unix` the next scheduled check is due, 0 when it is now, as
    /// before the first check. `None` when the user checks by hand.
    pub fn secs_until_update_check(&self, now_unix: i64) -> Option<u64> {
        if self.prefs.update_mode == UpdateMode::Manual {
            return None;
        }
        let interval = self.prefs.update_frequency.interval_secs();
        let due = match self.last_update_check_unix {
            // A check in the future means that the clock was set back.
            Some(last) if last <= now_unix => last.saturating_add(interval),
            _ => now_unix,
        };
        Some(u64::try_from(due.saturating_sub(now_unix)).unwrap_or(0))
    }

    /// Loads the settings from `data_dir`; a missing file gives the defaults. On Unix, makes an
    /// existing settings file owner-only, and `data_dir` too if Piluz has stored data there.
    pub fn load(data_dir: &Path) -> Result<Self, StoreError> {
        private::read_json_or_default(data_dir, Self::FILE_NAME).map(|(_, v)| v)
    }

    /// Writes the settings atomically (temporary file, sync, then rename), owner-only on Unix.
    /// Creates `data_dir` if it is missing.
    pub fn save(&self, data_dir: &Path) -> Result<(), StoreError> {
        private::write_json_atomic(data_dir, &data_dir.join(Self::FILE_NAME), self)
    }

    /// Writes only what Piluz records by itself: the last check for updates and the last place.
    /// Everything else in the file stays, values of a later version included, and so does a file
    /// that cannot be read, which gives an error.
    pub fn save_records(&self, data_dir: &Path) -> Result<(), StoreError> {
        type Object = serde_json::Map<String, serde_json::Value>;
        let (_, mut file): (_, Object) = private::read_json_or_default(data_dir, Self::FILE_NAME)?;
        let mut records = Object::new();
        records.insert(
            "last_update_check_unix".to_owned(),
            serde_json::to_value(self.last_update_check_unix)?,
        );
        records.insert(
            "last_place".to_owned(),
            serde_json::to_value(&self.last_place)?,
        );
        for (key, value) in records {
            if value.is_null() {
                file.remove(&key);
            } else {
                file.insert(key, value);
            }
        }
        private::write_json_atomic(data_dir, &data_dir.join(Self::FILE_NAME), &file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use zmodel::{ChannelId, UserId};

    fn place(view: SavedView) -> SavedPlace {
        SavedPlace {
            account: AccountId("acct-1".to_owned()),
            view: Some(view),
            top_message: Some(MessageId(41)),
            selected_message: None,
        }
    }

    #[test]
    fn settings_round_trip() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let data_dir = dir.path().join("piluz");
        assert_eq!(AppSettings::load(&data_dir)?, AppSettings::default());
        assert!(!data_dir.exists(), "loading creates nothing");
        for settings in [
            AppSettings {
                prefs: UserPreferences {
                    notifications_muted: true,
                    locale: Some("es".to_owned()),
                    sidebar_width: Some(311),
                    dm_list_width: Some(205),
                    font_size_percent: Some(115),
                    sidebar_section_font_size: Some(15),
                    font_family: Some("DejaVu Sans".to_owned()),
                    edit_enter_adds_line: true,
                    theme_mode: ThemeMode::Light,
                    theme_preset: ThemePreset::Grove,
                    background: BackgroundStyle::Mesh,
                    background_strength: BackgroundStrength::Vivid,
                    channel_indicator_style: ChannelIndicatorStyle::ColoredName,
                    channel_emojis: BTreeMap::from([("acct-1:7".to_owned(), "🚀".to_owned())]),
                    channel_markers: BTreeMap::from([(
                        "acct-1:8".to_owned(),
                        ChannelMarker::Diamond,
                    )]),
                    default_avatars: BTreeMap::from([(
                        "acct-1".to_owned(),
                        PresetAvatar {
                            character: AvatarCharacter::Owl,
                            color: AvatarColor::Teal,
                            shape: AvatarShape::RoundedSquare,
                        },
                    )]),
                    compact_topics: true,
                    compact_topic_name_width: Some(260),
                    update_mode: UpdateMode::Manual,
                    update_frequency: UpdateFrequency::SevenDays,
                    download_dir: Some("/tmp/piluz-downloads".to_owned()),
                },
                last_update_check_unix: Some(1_798_150_343),
                last_place: Some(place(SavedView::Conversation(
                    ConversationKey::channel_topic(ChannelId(7), "release"),
                ))),
            },
            AppSettings::default(),
        ] {
            settings.save(&data_dir)?;
            assert_eq!(AppSettings::load(&data_dir)?, settings);
        }
        assert_eq!(fs::read_dir(&data_dir)?.count(), 1, "no temporary file");
        Ok(())
    }

    #[test]
    fn missing_and_unknown_settings_do_not_fail_a_load() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join(AppSettings::FILE_NAME);
        fs::write(&file, "{}")?;
        assert_eq!(AppSettings::load(dir.path())?, AppSettings::default());
        fs::write(&file, r#"{"notifications_muted": true, "from_later": 1}"#)?;
        assert!(AppSettings::load(dir.path())?.prefs.notifications_muted);
        fs::write(&file, "not json")?;
        assert!(matches!(
            AppSettings::load(dir.path()),
            Err(StoreError::Json(_))
        ));
        Ok(())
    }

    /// `AppSettings` as 0.3.1 has it, which must still read what this version writes,
    /// and the other way round.
    #[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
    struct Settings031 {
        #[serde(default)]
        notifications_muted: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        locale: Option<String>,
    }

    #[test]
    fn pane_widths_go_to_0_3_1_and_back() -> Result<(), serde_json::Error> {
        let resized = AppSettings {
            prefs: UserPreferences {
                notifications_muted: true,
                locale: Some("es".to_owned()),
                sidebar_width: Some(311),
                dm_list_width: Some(205),
                download_dir: Some("/tmp/downloads".to_owned()),
                ..UserPreferences::default()
            },
            ..AppSettings::default()
        };
        let old: Settings031 = serde_json::from_str(&serde_json::to_string(&resized)?)?;
        let expected = Settings031 {
            notifications_muted: true,
            locale: Some("es".to_owned()),
        };
        assert_eq!(old, expected);
        // What 0.3.1 writes has no widths or download_dir, so they are the defaults again.
        let back: AppSettings = serde_json::from_str(&serde_json::to_string(&old)?)?;
        let defaults = AppSettings {
            prefs: UserPreferences {
                sidebar_width: None,
                dm_list_width: None,
                download_dir: None,
                ..resized.prefs
            },
            ..resized
        };
        assert_eq!(back, defaults);
        // Without a chosen width or download_dir the file has neither key.
        let serialized = serde_json::to_string(&back)?;
        assert!(!serialized.contains("width"));
        assert!(!serialized.contains("download_dir"));
        Ok(())
    }

    #[test]
    fn sidebar_section_font_size_is_rollback_safe() -> Result<(), serde_json::Error> {
        let custom = AppSettings {
            prefs: UserPreferences {
                sidebar_section_font_size: Some(16),
                ..UserPreferences::default()
            },
            ..AppSettings::default()
        };
        let old: Settings031 = serde_json::from_str(&serde_json::to_string(&custom)?)?;
        assert_eq!(old, Settings031::default());

        let invalid: AppSettings = serde_json::from_str(r#"{"sidebar_section_font_size": "big"}"#)?;
        assert_eq!(invalid.prefs.sidebar_section_font_size, None);

        let default_json = serde_json::to_string(&AppSettings::default())?;
        assert!(!default_json.contains("sidebar_section_font_size"));
        Ok(())
    }

    #[test]
    fn default_avatars_are_rollback_safe_and_omitted_when_empty() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join(AppSettings::FILE_NAME);

        // Omitted when empty or when only Initials is present.
        let default_json = serde_json::to_string(&AppSettings::default())?;
        assert!(!default_json.contains("default_avatars"), "{default_json}");
        let initials_only = AppSettings {
            prefs: UserPreferences {
                default_avatars: BTreeMap::from([("acct-1".to_owned(), PresetAvatar::default())]),
                ..UserPreferences::default()
            },
            ..AppSettings::default()
        };
        let initials_json = serde_json::to_string(&initials_only)?;
        assert!(
            !initials_json.contains("default_avatars"),
            "{initials_json}"
        );

        // Previous release ignores default_avatars cleanly.
        let saved = AppSettings {
            prefs: UserPreferences {
                notifications_muted: true,
                default_avatars: BTreeMap::from([(
                    "acct-1".to_owned(),
                    PresetAvatar {
                        character: AvatarCharacter::Cat,
                        color: AvatarColor::Berry,
                        shape: AvatarShape::RoundedSquare,
                    },
                )]),
                ..UserPreferences::default()
            },
            ..AppSettings::default()
        };
        let old: Settings031 = serde_json::from_str(&serde_json::to_string(&saved)?)?;
        assert!(old.notifications_muted);

        // Unknown/malformed character is ignored; unknown color/shape falls back to defaults;
        // other valid entries and settings survive intact.
        fs::write(
            &file,
            r#"{
                "notifications_muted": true,
                "default_avatars": {
                    "acct-valid": {"character": "fox", "color": "coral", "shape": "rounded_square"},
                    "acct-future-style": {"character": "penguin", "color": "neon_lime", "shape": "hexagon"},
                    "acct-future-char": {"character": "dragon", "color": "teal", "shape": "circle"},
                    "acct-initials": {"character": "initials", "color": "teal", "shape": "circle"},
                    "acct-bad": "not-an-object",
                    "": {"character": "bear"}
                }
            }"#,
        )?;
        let loaded = AppSettings::load(dir.path())?;
        assert!(loaded.prefs.notifications_muted);
        assert_eq!(
            loaded.prefs.default_avatars,
            BTreeMap::from([
                (
                    "acct-valid".to_owned(),
                    PresetAvatar {
                        character: AvatarCharacter::Fox,
                        color: AvatarColor::Coral,
                        shape: AvatarShape::RoundedSquare,
                    },
                ),
                (
                    "acct-future-style".to_owned(),
                    PresetAvatar {
                        character: AvatarCharacter::Penguin,
                        color: AvatarColor::Indigo,
                        shape: AvatarShape::Circle,
                    },
                ),
            ])
        );

        // Non-object default_avatars falls back to empty without losing other settings.
        fs::write(
            &file,
            r#"{"notifications_muted": true, "default_avatars": ["cat"]}"#,
        )?;
        let loaded = AppSettings::load(dir.path())?;
        assert!(loaded.prefs.notifications_muted);
        assert!(loaded.prefs.default_avatars.is_empty());
        Ok(())
    }

    #[test]
    fn an_invalid_setting_leaves_the_others_alone() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join(AppSettings::FILE_NAME);
        let saved = AppSettings {
            prefs: UserPreferences {
                notifications_muted: true,
                locale: Some("es".to_owned()),
                sidebar_width: Some(311),
                dm_list_width: Some(205),
                compact_topic_name_width: Some(260),
                edit_enter_adds_line: true,
                ..UserPreferences::default()
            },
            ..AppSettings::default()
        };
        let load_with = |key: &str, invalid: &str| -> Result<AppSettings, StoreError> {
            let mut json = serde_json::to_value(&saved)?;
            json[key] = serde_json::from_str(invalid)?;
            fs::write(&file, serde_json::to_vec(&json)?)?;
            AppSettings::load(dir.path())
        };
        for invalid in ["300.5", "-1", "\"300\"", "70000", "[300]", "null"] {
            let expected = AppSettings {
                prefs: UserPreferences {
                    sidebar_width: None,
                    ..saved.prefs.clone()
                },
                ..saved.clone()
            };
            assert_eq!(load_with("sidebar_width", invalid)?, expected, "{invalid}");
            let expected = AppSettings {
                prefs: UserPreferences {
                    dm_list_width: None,
                    ..saved.prefs.clone()
                },
                ..saved.clone()
            };
            assert_eq!(load_with("dm_list_width", invalid)?, expected, "{invalid}");
            let expected = AppSettings {
                prefs: UserPreferences {
                    compact_topic_name_width: None,
                    ..saved.prefs.clone()
                },
                ..saved.clone()
            };
            assert_eq!(
                load_with("compact_topic_name_width", invalid)?,
                expected,
                "{invalid}"
            );
        }
        let expected = AppSettings {
            prefs: UserPreferences {
                locale: None,
                ..saved.prefs.clone()
            },
            ..saved.clone()
        };
        assert_eq!(load_with("locale", "5")?, expected);
        let expected = AppSettings {
            prefs: UserPreferences {
                download_dir: None,
                ..saved.prefs.clone()
            },
            ..saved.clone()
        };
        for invalid in ["5", "true", "[1]", "{\"a\":1}", "\"   \""] {
            assert_eq!(load_with("download_dir", invalid)?, expected, "{invalid}");
        }
        for invalid in ["1", "\"true\"", "[true]", "null"] {
            let expected = AppSettings {
                prefs: UserPreferences {
                    edit_enter_adds_line: false,
                    ..saved.prefs.clone()
                },
                ..saved.clone()
            };
            let loaded = load_with("edit_enter_adds_line", invalid)?;
            assert_eq!(loaded, expected, "{invalid}");
        }
        for (valid, width) in [("0", 0), ("65535", u16::MAX)] {
            assert_eq!(
                load_with("sidebar_width", valid)?.prefs.sidebar_width,
                Some(width)
            );
        }
        Ok(())
    }

    #[test]
    fn the_previous_release_reads_this_file_and_this_one_reads_its_file()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let settings = AppSettings {
            prefs: UserPreferences {
                notifications_muted: true,
                locale: Some("es".to_owned()),
                update_mode: UpdateMode::Manual,
                update_frequency: UpdateFrequency::ThreeDays,
                ..UserPreferences::default()
            },
            last_update_check_unix: Some(5),
            last_place: Some(place(SavedView::Unread)),
        };
        settings.save(dir.path())?;
        let file = dir.path().join(AppSettings::FILE_NAME);
        let old: Settings031 = serde_json::from_slice(&fs::read(&file)?)?;
        assert_eq!(
            old,
            Settings031 {
                notifications_muted: true,
                locale: Some("es".to_owned()),
            }
        );

        fs::write(&file, r#"{"notifications_muted": true, "locale": "es"}"#)?;
        assert_eq!(
            AppSettings::load(dir.path())?,
            AppSettings {
                prefs: UserPreferences {
                    notifications_muted: true,
                    locale: Some("es".to_owned()),
                    ..UserPreferences::default()
                },
                ..AppSettings::default()
            }
        );
        let defaults = AppSettings::default();
        assert_eq!(defaults.prefs.update_mode, UpdateMode::Automatic);
        assert_eq!(defaults.prefs.update_frequency, UpdateFrequency::OneDay);
        Ok(())
    }

    #[test]
    fn each_frequency_has_its_name_in_the_file() -> Result<(), serde_json::Error> {
        for (frequency, name) in [
            (UpdateFrequency::OneDay, "\"one_day\""),
            (UpdateFrequency::ThreeDays, "\"three_days\""),
            (UpdateFrequency::SevenDays, "\"seven_days\""),
        ] {
            assert_eq!(serde_json::to_string(&frequency)?, name);
            let settings: AppSettings =
                serde_json::from_str(&format!("{{\"update_frequency\": {name}}}"))?;
            assert_eq!(settings.prefs.update_frequency, frequency);
        }
        let unknown: AppSettings = serde_json::from_str("{\"update_frequency\": \"weekly\"}")?;
        assert_eq!(unknown.prefs.update_frequency, UpdateFrequency::OneDay);
        Ok(())
    }

    #[test]
    fn values_of_a_later_version_cost_no_other_setting() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        fs::write(
            dir.path().join(AppSettings::FILE_NAME),
            r#"{
                "notifications_muted": true,
                "update_mode": "when_idle",
                "update_frequency": {"days": 3},
                "last_update_check_unix": "yesterday",
                "last_place": {"account": "acct-1", "view": {"board": 3}}
            }"#,
        )?;
        assert_eq!(
            AppSettings::load(dir.path())?,
            AppSettings {
                prefs: UserPreferences {
                    notifications_muted: true,
                    ..UserPreferences::default()
                },
                ..AppSettings::default()
            }
        );
        Ok(())
    }

    #[test]
    fn records_leave_the_rest_of_the_file_alone() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join(AppSettings::FILE_NAME);
        let settings = AppSettings {
            prefs: UserPreferences {
                notifications_muted: true,
                sidebar_width: Some(200),
                ..UserPreferences::default()
            },
            last_update_check_unix: Some(5),
            last_place: Some(place(SavedView::Unread)),
        };
        fs::write(
            &file,
            r#"{"locale": "tlh", "sidebar_width": 311, "dm_list_width": 205,
                "update_mode": "when_idle", "board": 3, "last_place": 1}"#,
        )?;
        settings.save_records(dir.path())?;
        let written: serde_json::Value = serde_json::from_slice(&fs::read(&file)?)?;
        assert_eq!(
            written,
            serde_json::json!({
                "locale": "tlh",
                "sidebar_width": 311,
                "dm_list_width": 205,
                "update_mode": "when_idle",
                "board": 3,
                "last_update_check_unix": 5,
                "last_place": {"account": "acct-1", "view": "unread", "top_message": 41},
            })
        );
        AppSettings::default().save_records(dir.path())?;
        let written: serde_json::Value = serde_json::from_slice(&fs::read(&file)?)?;
        assert_eq!(
            written,
            serde_json::json!({
                "locale": "tlh",
                "sidebar_width": 311,
                "dm_list_width": 205,
                "update_mode": "when_idle",
                "board": 3,
            })
        );

        fs::write(&file, "{ not json")?;
        assert!(settings.save_records(dir.path()).is_err());
        assert_eq!(fs::read_to_string(&file)?, "{ not json");
        Ok(())
    }

    #[test]
    fn a_view_survives_the_round_trip_and_a_search_is_not_saved()
    -> Result<(), Box<dyn std::error::Error>> {
        let topic = ConversationKey::channel_topic(ChannelId(7), "release");
        let dm = ConversationKey::direct_message([UserId(1), UserId(2)]);
        for view in [
            ActiveView::Conversation(topic),
            ActiveView::Inbox { selected: Some(dm) },
            ActiveView::Inbox { selected: None },
            ActiveView::CombinedFeed,
            ActiveView::Unread,
            ActiveView::Starred,
            ActiveView::Mentions,
            ActiveView::Channel(ChannelId(9)),
        ] {
            let saved = SavedView::of(&view).ok_or("not saved")?;
            let json = serde_json::to_string(&place(saved))?;
            let read: SavedPlace = serde_json::from_str(&json)?;
            assert_eq!(read.view.map(ActiveView::from), Some(view));
        }
        assert_eq!(
            SavedView::of(&ActiveView::Drafts),
            None,
            "0.10.0 cannot read it"
        );
        for query in ["salary", ""] {
            let query = query.to_owned();
            assert_eq!(
                SavedView::of(&ActiveView::Search {
                    query: query.clone()
                }),
                None
            );
            assert_eq!(
                SavedView::of(&ActiveView::AllOrganizationsSearch { query }),
                None
            );
        }
        Ok(())
    }

    #[test]
    fn scheduled_checks_follow_the_mode_and_the_frequency() {
        const NOW: i64 = 1_798_150_343;
        const DAY: i64 = 86_400;
        let wait = |update_mode, update_frequency, last_update_check_unix| {
            AppSettings {
                prefs: UserPreferences {
                    update_mode,
                    update_frequency,
                    ..UserPreferences::default()
                },
                last_update_check_unix,
                ..AppSettings::default()
            }
            .secs_until_update_check(NOW)
        };
        use UpdateFrequency::{OneDay, SevenDays, ThreeDays};
        use UpdateMode::{Automatic, Manual};
        for frequency in [OneDay, ThreeDays, SevenDays] {
            assert_eq!(wait(Manual, frequency, None), None);
        }
        for (frequency, last, expected) in [
            (OneDay, None, 0),
            (OneDay, Some(NOW - DAY), 0),
            (OneDay, Some(NOW - DAY + 60), 60),
            (OneDay, Some(NOW), 86_400),
            (ThreeDays, None, 0),
            (ThreeDays, Some(NOW - DAY), 2 * 86_400),
            (ThreeDays, Some(NOW - 3 * DAY), 0),
            (SevenDays, None, 0),
            (SevenDays, Some(NOW - 3 * DAY), 4 * 86_400),
            (SevenDays, Some(NOW - 7 * DAY + 1), 1),
            (SevenDays, Some(NOW - 7 * DAY), 0),
            // The clock was set back.
            (SevenDays, Some(NOW + 1), 0),
            (SevenDays, Some(i64::MIN), 0),
            (SevenDays, Some(i64::MAX), 0),
        ] {
            assert_eq!(
                wait(Automatic, frequency, last),
                Some(expected),
                "{frequency:?} {last:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_settings_file_is_owner_only() -> Result<(), StoreError> {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| -> std::io::Result<u32> {
            Ok(fs::metadata(path)?.permissions().mode() & 0o777)
        };
        let set = |path: &Path, mode| fs::set_permissions(path, fs::Permissions::from_mode(mode));
        let dir = tempfile::tempdir()?;
        let data_dir = dir.path().join("piluz");
        let file = data_dir.join(AppSettings::FILE_NAME);
        AppSettings::default().save(&data_dir)?;
        assert_eq!((mode(&data_dir)?, mode(&file)?), (0o700, 0o600));

        for save in [false, true] {
            set(&file, 0o644)?;
            if save {
                AppSettings::default().save(&data_dir)?;
            } else {
                AppSettings::load(&data_dir)?;
            }
            assert_eq!(mode(&file)?, 0o600);
        }

        // A directory with nothing but a `settings.json` can belong to another program.
        set(&data_dir, 0o755)?;
        AppSettings::load(&data_dir)?;
        assert_eq!(mode(&data_dir)?, 0o755);
        fs::write(data_dir.join(private::ACCOUNTS_FILE), "{}")?;
        AppSettings::load(&data_dir)?;
        assert_eq!(mode(&data_dir)?, 0o700);
        Ok(())
    }

    #[test]
    fn channel_customization_settings_are_rollback_safe() -> Result<(), Box<dyn std::error::Error>>
    {
        let defaults = AppSettings::default();
        let default_json = serde_json::to_string(&defaults)?;
        assert!(!default_json.contains("channel_indicator_style"));
        assert!(!default_json.contains("channel_emojis"));
        assert!(!default_json.contains("channel_markers"));

        let mut custom = AppSettings::default();
        custom.prefs.channel_indicator_style = ChannelIndicatorStyle::ColoredName;
        custom.prefs.set_channel_emoji(
            &AccountId("acct-1".to_owned()),
            ChannelId(7),
            Some("🏠".to_owned()),
        );
        let encoded = serde_json::to_string(&custom)?;
        assert!(encoded.contains("\"channel_indicator_style\":\"colored_name\""));
        assert!(encoded.contains("\"acct-1:7\":\"🏠\""));

        // Older release ignores the new keys.
        let old: Settings031 = serde_json::from_str(&encoded)?;
        assert_eq!(old, Settings031::default());

        // Unknown indicator style and malformed emoji entries fall back cleanly without dropping
        // other settings.
        let corrupted = r#"{
            "notifications_muted": true,
            "channel_indicator_style": "glowing_border",
            "channel_emojis": {
                "acct-1:7": "🚀",
                "acct-1:8": "   ",
                "acct-1:9": 123,
                "": "🏠",
                "acct-1:10": "bad\nemoji"
            }
        }"#;
        let loaded: AppSettings = serde_json::from_str(corrupted)?;
        assert!(loaded.prefs.notifications_muted);
        assert_eq!(
            loaded.prefs.channel_indicator_style,
            ChannelIndicatorStyle::Plain
        );
        assert_eq!(
            loaded.prefs.channel_emojis,
            BTreeMap::from([("acct-1:7".to_owned(), "🚀".to_owned())])
        );

        let wrong_type: AppSettings =
            serde_json::from_str(r#"{"notifications_muted": true, "channel_emojis": ["🚀"]}"#)?;
        assert!(wrong_type.prefs.notifications_muted);
        assert!(wrong_type.prefs.channel_emojis.is_empty());
        Ok(())
    }

    /// `channel_indicator_style` as 0.19.0 has it.
    #[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum IndicatorStyle0190 {
        #[default]
        Dot,
        ColoredName,
    }

    #[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
    struct Settings0190 {
        #[serde(default)]
        notifications_muted: bool,
        #[serde(default, deserialize_with = "or_default")]
        channel_indicator_style: IndicatorStyle0190,
    }

    #[test]
    fn each_channel_indicator_style_goes_to_0_19_0_and_back() -> Result<(), serde_json::Error> {
        use ChannelIndicatorStyle::{Card, ColoredName, Dot, Plain, Square};
        for (style, name, old_style) in [
            (Plain, None, IndicatorStyle0190::Dot),
            (Dot, Some("dot"), IndicatorStyle0190::Dot),
            (Square, Some("square"), IndicatorStyle0190::Dot),
            (
                ColoredName,
                Some("colored_name"),
                IndicatorStyle0190::ColoredName,
            ),
            (Card, Some("card"), IndicatorStyle0190::Dot),
        ] {
            let mut settings = AppSettings::default();
            settings.prefs.notifications_muted = true;
            settings.prefs.channel_indicator_style = style;
            let json = serde_json::to_value(&settings)?;
            let saved = json.get("channel_indicator_style");
            assert_eq!(saved.and_then(|v| v.as_str()), name, "{style:?}");
            assert_eq!(
                serde_json::from_value::<Settings0190>(json.clone())?,
                Settings0190 {
                    notifications_muted: true,
                    channel_indicator_style: old_style,
                }
            );
            assert_eq!(serde_json::from_value::<AppSettings>(json)?, settings);
        }
        Ok(())
    }

    #[test]
    fn channel_markers_are_rollback_safe() -> Result<(), serde_json::Error> {
        let mut settings = AppSettings::default();
        let account = AccountId("acct-1".to_owned());
        for (id, marker) in (1..).zip(ChannelMarker::ALL) {
            settings
                .prefs
                .set_channel_marker(&account, ChannelId(id), marker);
        }
        let json = serde_json::to_value(&settings)?;
        assert_eq!(
            json["channel_markers"],
            serde_json::json!({
                "acct-1:2": "dot",
                "acct-1:3": "square",
                "acct-1:4": "diamond",
                "acct-1:5": "hash",
                "acct-1:6": "none",
            })
        );
        let old: Settings0190 = serde_json::from_value(json.clone())?;
        assert_eq!(old, Settings0190::default());
        assert_eq!(serde_json::from_value::<AppSettings>(json)?, settings);

        // An entry of a later version costs no other entry and no other setting.
        let loaded: AppSettings = serde_json::from_str(
            r#"{
                "notifications_muted": true,
                "channel_indicator_style": "card",
                "channel_emojis": {"acct-1:7": "🚀"},
                "channel_markers": {
                    "acct-1:8": "hash",
                    "acct-1:9": "octagon",
                    "acct-1:10": 3,
                    "acct-1:11": null,
                    "acct-1:12": "default",
                    "acct-1:13": {"square": 2},
                    "": "dot",
                    "bad\nkey": "dot"
                }
            }"#,
        )?;
        assert!(loaded.prefs.notifications_muted);
        assert_eq!(
            loaded.prefs.channel_indicator_style,
            ChannelIndicatorStyle::Card
        );
        assert_eq!(
            loaded.prefs.channel_emojis,
            BTreeMap::from([("acct-1:7".to_owned(), "🚀".to_owned())])
        );
        assert_eq!(
            loaded.prefs.channel_markers,
            BTreeMap::from([("acct-1:8".to_owned(), ChannelMarker::Hash)])
        );
        for invalid in ["[\"dot\"]", "\"dot\"", "7", "null"] {
            let loaded: AppSettings = serde_json::from_str(&format!(
                r#"{{"notifications_muted": true, "channel_markers": {invalid}}}"#
            ))?;
            assert!(loaded.prefs.notifications_muted, "{invalid}");
            assert!(loaded.prefs.channel_markers.is_empty(), "{invalid}");
        }
        Ok(())
    }
}
