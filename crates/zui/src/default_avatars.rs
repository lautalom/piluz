//! Built-in selectable character avatars and shared user avatar rendering.
//!
//! Each character is a multi-color SVG [`rune::Icon`] rendered over a curated high-contrast
//! background color in either a circle or rounded-square frame. Users without an uploaded
//! Zulip profile picture can customize these locally per Account, even offline or when the
//! Organization disables server avatar changes.

use rune::{Color, El, Icon, Pixels, SurfaceFit, TextStyle, Tx, col, el, icon, row, text};
use zmodel::{AvatarCharacter, AvatarColor, AvatarShape, PresenceStatus, PresetAvatar};

use crate::composer::small_button;
use crate::dm_inbox::presence_dot;
use crate::i18n::{Tr, t};
use crate::icons::CHECK;
use crate::profile::ProfileView;
use crate::settings::{choice, choices};
use crate::state::{HasViewState, PiluzViewState, initials};
use crate::theme::{Palette, SMALL};

/// Outer side of the presence dot on an avatar, its ring included.
const AVATAR_DOT: f32 = 12.0;

/// White ink used over curated avatar background colors (all meet WCAG AA >= 4.5:1).
fn avatar_white() -> Color {
    Color::srgb(0xffffff)
}

static ROBOT: Icon = Icon {
    name: "piluz-avatar-robot",
    view: 48.0,
    body: concat!(
        r##"<rect x="22.5" y="4" width="3" height="6" rx="1.5" fill="#CBD5E1"/>"##,
        r##"<circle cx="24" cy="4.5" r="3" fill="#38BDF8"/>"##,
        r##"<rect x="6" y="18" width="4" height="10" rx="2" fill="#94A3B8"/>"##,
        r##"<rect x="38" y="18" width="4" height="10" rx="2" fill="#94A3B8"/>"##,
        r##"<rect x="10" y="10" width="28" height="27" rx="8" fill="#E2E8F0"/>"##,
        r##"<rect x="14" y="15" width="20" height="11" rx="4" fill="#1E293B"/>"##,
        r##"<circle cx="19.5" cy="20.5" r="2.6" fill="#38BDF8"/>"##,
        r##"<circle cx="28.5" cy="20.5" r="2.6" fill="#38BDF8"/>"##,
        r##"<circle cx="20.3" cy="19.7" r="0.9" fill="#FFFFFF"/>"##,
        r##"<circle cx="29.3" cy="19.7" r="0.9" fill="#FFFFFF"/>"##,
        r##"<rect x="17" y="30" width="14" height="3.2" rx="1.6" fill="#475569"/>"##,
        r##"<rect x="19" y="38.5" width="10" height="4.5" rx="2" fill="#CBD5E1"/>"##,
    ),
};

static CAT: Icon = Icon {
    name: "piluz-avatar-cat",
    view: 48.0,
    body: concat!(
        r##"<path fill="#FDBA74" d="M10 21L12 7l10 8z"/>"##,
        r##"<path fill="#FDBA74" d="M38 21L36 7l-10 8z"/>"##,
        r##"<path fill="#FDA4AF" d="M12.5 18.5L13.8 10.8l6.2 5z"/>"##,
        r##"<path fill="#FDA4AF" d="M35.5 18.5L34.2 10.8l-6.2 5z"/>"##,
        r##"<ellipse cx="24" cy="27" rx="15" ry="13.5" fill="#FED7AA"/>"##,
        r##"<ellipse cx="24" cy="31" rx="8.5" ry="6.5" fill="#FFF7ED"/>"##,
        r##"<circle cx="18" cy="24.5" r="2.8" fill="#1E293B"/>"##,
        r##"<circle cx="30" cy="24.5" r="2.8" fill="#1E293B"/>"##,
        r##"<circle cx="18.9" cy="23.6" r="1" fill="#FFFFFF"/>"##,
        r##"<circle cx="30.9" cy="23.6" r="1" fill="#FFFFFF"/>"##,
        r##"<path fill="#F43F5E" d="M21.5 28.5h5L24 31.5z"/>"##,
        r##"<path d="M20.5 33.5q3.5 2.5 7 0" stroke="#7C2D12" stroke-width="1.6" fill="none" stroke-linecap="round"/>"##,
        r##"<path d="M9 28h5M9.5 31.5h4.5M34 28h5M34 31.5h4.5" stroke="#9A3412" stroke-width="1.3" stroke-linecap="round"/>"##,
    ),
};

static OWL: Icon = Icon {
    name: "piluz-avatar-owl",
    view: 48.0,
    body: concat!(
        r##"<path fill="#D97706" stroke="#FEF3C7" stroke-width="1.4" stroke-linejoin="round" d="M11 16L9 7l9 6zM37 16l2-9-9 6z"/>"##,
        r##"<ellipse cx="24" cy="26.5" rx="15" ry="15.5" fill="#C26D1F" stroke="#FEF3C7" stroke-width="1.6"/>"##,
        r##"<ellipse cx="24" cy="33" rx="10" ry="8" fill="#FEF3C7"/>"##,
        r##"<circle cx="18" cy="22" r="6.5" fill="#FFFBEB"/>"##,
        r##"<circle cx="30" cy="22" r="6.5" fill="#FFFBEB"/>"##,
        r##"<circle cx="18.3" cy="22" r="3.4" fill="#1E293B"/>"##,
        r##"<circle cx="29.7" cy="22" r="3.4" fill="#1E293B"/>"##,
        r##"<circle cx="19.4" cy="20.8" r="1.1" fill="#FFFFFF"/>"##,
        r##"<circle cx="30.8" cy="20.8" r="1.1" fill="#FFFFFF"/>"##,
        r##"<path fill="#F59E0B" d="M21.2 26.5h5.6L24 31.5z"/>"##,
        r##"<path d="M18 34.5q2 1.8 4 0M26 34.5q2 1.8 4 0" stroke="#D97706" stroke-width="1.5" fill="none" stroke-linecap="round"/>"##,
    ),
};

static FOX: Icon = Icon {
    name: "piluz-avatar-fox",
    view: 48.0,
    body: concat!(
        r##"<path fill="#EA580C" d="M9 22L11 6l11 9zM39 22L37 6l-11 9z"/>"##,
        r##"<path fill="#1E293B" d="M10.4 11.5L11 6l4.6 3.8zM37.6 11.5L37 6l-4.6 3.8z"/>"##,
        r##"<path fill="#FEF3C7" d="M12.5 19L13.5 12l5.8 4.8zM35.5 19L34.5 12l-5.8 4.8z"/>"##,
        r##"<path fill="#F97316" d="M9 25c0-7.5 6.7-13 15-13s15 5.5 15 13c0 7-6.5 15-15 15S9 32 9 25z"/>"##,
        r##"<path fill="#FFF7ED" d="M9.5 27c4.2 0 7.5 3.5 14.5 12.5C15.5 39 10.5 33.5 9.5 27z"/>"##,
        r##"<path fill="#FFF7ED" d="M38.5 27c-4.2 0-7.5 3.5-14.5 12.5C32.5 39 37.5 33.5 38.5 27z"/>"##,
        r##"<circle cx="18" cy="24" r="2.6" fill="#1E293B"/>"##,
        r##"<circle cx="30" cy="24" r="2.6" fill="#1E293B"/>"##,
        r##"<circle cx="18.8" cy="23.2" r="0.9" fill="#FFFFFF"/>"##,
        r##"<circle cx="30.8" cy="23.2" r="0.9" fill="#FFFFFF"/>"##,
        r##"<ellipse cx="24" cy="31.5" rx="3.2" ry="2.2" fill="#1E293B"/>"##,
    ),
};

static GHOST: Icon = Icon {
    name: "piluz-avatar-ghost",
    view: 48.0,
    body: concat!(
        r##"<path fill="#F8FAFC" d="M11 23c0-8.2 5.8-14.5 13-14.5S37 14.8 37 23v16.5c0 1.2-1.4 1.8-2.3 1l-3.4-3.1-3.6 3.2c-.8.7-2 .7-2.8 0l-3.6-3.2-3.6 3.2c-.8.7-2 .7-2.8 0l-3.9-3.1V23z"/>"##,
        r##"<ellipse cx="18.5" cy="23" rx="2.6" ry="3.4" fill="#1E293B"/>"##,
        r##"<ellipse cx="29.5" cy="23" rx="2.6" ry="3.4" fill="#1E293B"/>"##,
        r##"<circle cx="19.3" cy="21.7" r="1" fill="#FFFFFF"/>"##,
        r##"<circle cx="30.3" cy="21.7" r="1" fill="#FFFFFF"/>"##,
        r##"<ellipse cx="14.5" cy="27.5" rx="2.5" ry="1.4" fill="#FDA4AF"/>"##,
        r##"<ellipse cx="33.5" cy="27.5" rx="2.5" ry="1.4" fill="#FDA4AF"/>"##,
        r##"<circle cx="24" cy="28.5" r="2.2" fill="#334155"/>"##,
    ),
};

static ASTRONAUT: Icon = Icon {
    name: "piluz-avatar-astronaut",
    view: 48.0,
    body: concat!(
        r##"<rect x="7" y="19" width="4" height="10" rx="2" fill="#94A3B8"/>"##,
        r##"<rect x="37" y="19" width="4" height="10" rx="2" fill="#94A3B8"/>"##,
        r##"<circle cx="24" cy="23" r="15" fill="#F8FAFC"/>"##,
        r##"<rect x="13" y="14" width="22" height="16" rx="8" fill="#1E293B"/>"##,
        r##"<path d="M16.5 18.5c1.5-2 4.5-2.5 7-2" stroke="#60A5FA" stroke-width="2" fill="none" stroke-linecap="round"/>"##,
        r##"<circle cx="19.5" cy="22.5" r="2.1" fill="#F8FAFC"/>"##,
        r##"<circle cx="28.5" cy="22.5" r="2.1" fill="#F8FAFC"/>"##,
        r##"<path d="M21 26.2q3 2 6 0" stroke="#93C5FD" stroke-width="1.6" fill="none" stroke-linecap="round"/>"##,
        r##"<rect x="14" y="36" width="20" height="5" rx="2.5" fill="#F97316"/>"##,
    ),
};

static PENGUIN: Icon = Icon {
    name: "piluz-avatar-penguin",
    view: 48.0,
    body: concat!(
        r##"<ellipse cx="24" cy="26" rx="15" ry="16" fill="#1E293B" stroke="#E2E8F0" stroke-width="1.8"/>"##,
        r##"<path fill="#F8FAFC" d="M24 20c-2-3.5-8.5-3-9.5 3.5-1 6.5 3.2 14.5 9.5 14.5s10.5-8 9.5-14.5C32.5 17 26 16.5 24 20z"/>"##,
        r##"<circle cx="18.2" cy="23" r="2.4" fill="#0F172A"/>"##,
        r##"<circle cx="29.8" cy="23" r="2.4" fill="#0F172A"/>"##,
        r##"<circle cx="19" cy="22.2" r="0.9" fill="#FFFFFF"/>"##,
        r##"<circle cx="30.6" cy="22.2" r="0.9" fill="#FFFFFF"/>"##,
        r##"<ellipse cx="14.8" cy="27.2" rx="2.2" ry="1.3" fill="#FDA4AF"/>"##,
        r##"<ellipse cx="33.2" cy="27.2" rx="2.2" ry="1.3" fill="#FDA4AF"/>"##,
        r##"<path fill="#F59E0B" d="M19.5 26.5h9L24 32z"/>"##,
    ),
};

static BEAR: Icon = Icon {
    name: "piluz-avatar-bear",
    view: 48.0,
    body: concat!(
        r##"<circle cx="13" cy="14" r="6" fill="#D97706"/>"##,
        r##"<circle cx="35" cy="14" r="6" fill="#D97706"/>"##,
        r##"<circle cx="13" cy="14" r="3.2" fill="#FDE68A"/>"##,
        r##"<circle cx="35" cy="14" r="3.2" fill="#FDE68A"/>"##,
        r##"<circle cx="24" cy="26" r="14.5" fill="#F59E0B"/>"##,
        r##"<ellipse cx="24" cy="30.5" rx="7.5" ry="5.8" fill="#FEF3C7"/>"##,
        r##"<circle cx="18.2" cy="23" r="2.5" fill="#1E293B"/>"##,
        r##"<circle cx="29.8" cy="23" r="2.5" fill="#1E293B"/>"##,
        r##"<circle cx="19" cy="22.2" r="0.9" fill="#FFFFFF"/>"##,
        r##"<circle cx="30.6" cy="22.2" r="0.9" fill="#FFFFFF"/>"##,
        r##"<ellipse cx="24" cy="28.2" rx="3" ry="2" fill="#1E293B"/>"##,
        r##"<path d="M21 32.2q3 2.2 6 0" stroke="#78350F" stroke-width="1.6" fill="none" stroke-linecap="round"/>"##,
    ),
};

static OCTOPUS: Icon = Icon {
    name: "piluz-avatar-octopus",
    view: 48.0,
    body: concat!(
        r##"<circle cx="24" cy="21" r="13.5" fill="#F472B6"/>"##,
        r##"<circle cx="19" cy="14" r="2.5" fill="#FBCFE8"/>"##,
        r##"<path d="M12 31c-2 4.5-.5 8.5 2.5 8.5 2 0 3-2.5 3.5-5.5M18 33c-.5 4.5.8 8 3 8s3-3 3-6.5M24 34.5c0 3.5.8 6.5 3 6.5s3.5-3.5 3-8M30 34c.5 3 1.5 5.5 3.5 5.5 3 0 4.5-4 2.5-8.5" stroke="#F472B6" stroke-width="4.2" fill="none" stroke-linecap="round"/>"##,
        r##"<circle cx="18.5" cy="21.5" r="2.9" fill="#1E293B"/>"##,
        r##"<circle cx="29.5" cy="21.5" r="2.9" fill="#1E293B"/>"##,
        r##"<circle cx="19.4" cy="20.5" r="1" fill="#FFFFFF"/>"##,
        r##"<circle cx="30.4" cy="20.5" r="1" fill="#FFFFFF"/>"##,
        r##"<path d="M21 26.8q3 2.4 6 0" stroke="#831843" stroke-width="1.7" fill="none" stroke-linecap="round"/>"##,
    ),
};

static SPROUT: Icon = Icon {
    name: "piluz-avatar-sprout",
    view: 48.0,
    body: concat!(
        r##"<path fill="#4ADE80" d="M24 16c-1-6-6.5-10-12-9 0 5.5 4.5 10 12 9z"/>"##,
        r##"<path fill="#22C55E" d="M24 16c1-6 6.5-10 12-9 0 5.5-4.5 10-12 9z"/>"##,
        r##"<circle cx="24" cy="28" r="13.5" fill="#DCFCE7"/>"##,
        r##"<circle cx="18.5" cy="26.5" r="2.6" fill="#1E293B"/>"##,
        r##"<circle cx="29.5" cy="26.5" r="2.6" fill="#1E293B"/>"##,
        r##"<circle cx="19.3" cy="25.6" r="0.9" fill="#FFFFFF"/>"##,
        r##"<circle cx="30.3" cy="25.6" r="0.9" fill="#FFFFFF"/>"##,
        r##"<ellipse cx="14.5" cy="30.2" rx="2.3" ry="1.3" fill="#FDA4AF"/>"##,
        r##"<ellipse cx="33.5" cy="30.2" rx="2.3" ry="1.3" fill="#FDA4AF"/>"##,
        r##"<path d="M20.8 31.8q3.2 2.4 6.4 0" stroke="#166534" stroke-width="1.7" fill="none" stroke-linecap="round"/>"##,
    ),
};

/// Returns the multi-color SVG [`Icon`] for a selectable character, or `None` for
/// [`AvatarCharacter::Initials`].
pub(crate) fn character_icon(character: AvatarCharacter) -> Option<&'static Icon> {
    Some(match character {
        AvatarCharacter::Initials => return None,
        AvatarCharacter::Robot => &ROBOT,
        AvatarCharacter::Cat => &CAT,
        AvatarCharacter::Owl => &OWL,
        AvatarCharacter::Fox => &FOX,
        AvatarCharacter::Ghost => &GHOST,
        AvatarCharacter::Astronaut => &ASTRONAUT,
        AvatarCharacter::Penguin => &PENGUIN,
        AvatarCharacter::Bear => &BEAR,
        AvatarCharacter::Octopus => &OCTOPUS,
        AvatarCharacter::Sprout => &SPROUT,
    })
}

/// Curated WCAG-safe background color for a preset avatar.
pub(crate) fn avatar_color_rgb(color: AvatarColor) -> Color {
    match color {
        AvatarColor::Indigo => Color::srgb(0x3b4a8c),
        AvatarColor::Berry => Color::srgb(0x8f2d56),
        AvatarColor::Teal => Color::srgb(0x1d6b5e),
        AvatarColor::Amber => Color::srgb(0x8c4a14),
        AvatarColor::Ocean => Color::srgb(0x1d598a),
        AvatarColor::Plum => Color::srgb(0x5e3b8c),
        AvatarColor::Forest => Color::srgb(0x2e6638),
        AvatarColor::Coral => Color::srgb(0xa1352b),
    }
}

/// Corner radius for `shape` at a given avatar `size`.
pub(crate) fn avatar_shape_radius(shape: AvatarShape, size: f32) -> f32 {
    match shape {
        AvatarShape::Circle => size / 2.0,
        AvatarShape::RoundedSquare => (size * 0.24).round().clamp(6.0, 18.0),
    }
}

pub(crate) fn character_key(character: AvatarCharacter) -> &'static str {
    match character {
        AvatarCharacter::Initials => "initials",
        AvatarCharacter::Robot => "robot",
        AvatarCharacter::Cat => "cat",
        AvatarCharacter::Owl => "owl",
        AvatarCharacter::Fox => "fox",
        AvatarCharacter::Ghost => "ghost",
        AvatarCharacter::Astronaut => "astronaut",
        AvatarCharacter::Penguin => "penguin",
        AvatarCharacter::Bear => "bear",
        AvatarCharacter::Octopus => "octopus",
        AvatarCharacter::Sprout => "sprout",
    }
}

pub(crate) fn color_key(color: AvatarColor) -> &'static str {
    match color {
        AvatarColor::Indigo => "indigo",
        AvatarColor::Berry => "berry",
        AvatarColor::Teal => "teal",
        AvatarColor::Amber => "amber",
        AvatarColor::Ocean => "ocean",
        AvatarColor::Plum => "plum",
        AvatarColor::Forest => "forest",
        AvatarColor::Coral => "coral",
    }
}

pub(crate) fn shape_key(shape: AvatarShape) -> &'static str {
    match shape {
        AvatarShape::Circle => "circle",
        AvatarShape::RoundedSquare => "rounded-square",
    }
}

pub(crate) fn character_name(tr: Tr, character: AvatarCharacter) -> &'static str {
    match character {
        AvatarCharacter::Initials => t!(tr, "avatar.character_initials"),
        AvatarCharacter::Robot => t!(tr, "avatar.character_robot"),
        AvatarCharacter::Cat => t!(tr, "avatar.character_cat"),
        AvatarCharacter::Owl => t!(tr, "avatar.character_owl"),
        AvatarCharacter::Fox => t!(tr, "avatar.character_fox"),
        AvatarCharacter::Ghost => t!(tr, "avatar.character_ghost"),
        AvatarCharacter::Astronaut => t!(tr, "avatar.character_astronaut"),
        AvatarCharacter::Penguin => t!(tr, "avatar.character_penguin"),
        AvatarCharacter::Bear => t!(tr, "avatar.character_bear"),
        AvatarCharacter::Octopus => t!(tr, "avatar.character_octopus"),
        AvatarCharacter::Sprout => t!(tr, "avatar.character_sprout"),
    }
}

pub(crate) fn color_name(tr: Tr, color: AvatarColor) -> &'static str {
    match color {
        AvatarColor::Indigo => t!(tr, "avatar.color_indigo"),
        AvatarColor::Berry => t!(tr, "avatar.color_berry"),
        AvatarColor::Teal => t!(tr, "avatar.color_teal"),
        AvatarColor::Amber => t!(tr, "avatar.color_amber"),
        AvatarColor::Ocean => t!(tr, "avatar.color_ocean"),
        AvatarColor::Plum => t!(tr, "avatar.color_plum"),
        AvatarColor::Forest => t!(tr, "avatar.color_forest"),
        AvatarColor::Coral => t!(tr, "avatar.color_coral"),
    }
}

pub(crate) fn shape_name(tr: Tr, shape: AvatarShape) -> &'static str {
    match shape {
        AvatarShape::Circle => t!(tr, "avatar.shape_circle"),
        AvatarShape::RoundedSquare => t!(tr, "avatar.shape_rounded_square"),
    }
}

/// Renders the signed-in user's avatar with consistent precedence:
/// 1. Uploaded custom Zulip photo (`has_custom_picture` with decoded `pixels`).
/// 2. Chosen local [`PresetAvatar`] character portrait (when set).
/// 3. Downloaded server avatar `pixels` if available, else themed initials circle.
///
/// An optional `presence` indicator dot is overlaid cleanly on the lower-right corner
/// in a ring of `surface`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn user_avatar(
    p: &Palette,
    pixels: Option<&Pixels>,
    has_custom_picture: bool,
    preset: Option<PresetAvatar>,
    initials_text: &str,
    seed: u64,
    size: f32,
    initials_font: TextStyle,
    presence: Option<PresenceStatus>,
    surface: Color,
) -> El {
    let active_preset = preset.and_then(PresetAvatar::normalized);
    let show_photo = match pixels {
        Some(_) if has_custom_picture => true,
        Some(_) => active_preset.is_none(),
        None => false,
    };
    let face = if show_photo && let Some(pixels) = pixels {
        el().key("img")
            .size(size, size)
            .radius(size / 2.0)
            .pixels_fit(pixels, SurfaceFit::Fill)
            .a11y_hidden()
    } else if let Some(preset) = active_preset
        && let Some(art) = character_icon(preset.character)
    {
        let radius = avatar_shape_radius(preset.shape, size);
        let art_size = (size * 0.78).round();
        el().key("preset")
            .size(size, size)
            .radius(radius)
            .center()
            .fill(avatar_color_rgb(preset.color))
            .a11y_hidden()
            .child(icon(art, art_size).key("character").a11y_hidden())
    } else {
        let colors = p.avatar_bg.len() as u64;
        let fill = usize::try_from(seed % colors)
            .ok()
            .and_then(|i| p.avatar_bg.get(i))
            .copied()
            .unwrap_or(p.raised);
        el().key("face")
            .size(size, size)
            .radius(size / 2.0)
            .center()
            .fill(fill)
            .a11y_hidden()
            .child(
                text(initials_text.to_owned())
                    .key("initials")
                    .font(initials_font)
                    .color(p.avatar_text)
                    .a11y_hidden(),
            )
    };
    let dot = presence.map(|status| {
        let at = size - AVATAR_DOT + 1.0;
        el().key("presence")
            .absolute(at, at)
            .size(AVATAR_DOT, AVATAR_DOT)
            .radius(AVATAR_DOT / 2.0)
            .center()
            .fill(surface)
            .a11y_hidden()
            .child(presence_dot(p, status))
    });
    el().key("avatar")
        .size(size, size)
        .shrink_by(0.0)
        .a11y_hidden()
        .child(face)
        .children(dot)
}

/// Interactive local character avatar customizer, shared between Settings -> Account and the
/// OwnStatus dialog. Works offline and even when server avatar changes are disabled.
pub(crate) fn preset_avatar_picker<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    profile: &ProfileView,
    key_prefix: &'static str,
    reset_key: &'static str,
) -> El {
    let tr = v.tr();
    let current = v.default_avatar_for(&profile.account);
    let selected_char = current.map_or(AvatarCharacter::Initials, |pr| pr.character);
    let active_color = current.map_or(AvatarColor::default(), |pr| pr.color);
    let active_shape = current.map_or(AvatarShape::default(), |pr| pr.shape);
    let user_initials = initials(&profile.name);
    let seed = profile.user_id.map_or(0, |id| id.0);
    let colors_len = p.avatar_bg.len() as u64;
    let initials_bg = usize::try_from(seed % colors_len)
        .ok()
        .and_then(|i| p.avatar_bg.get(i))
        .copied()
        .unwrap_or(p.raised);

    let char_tiles = AvatarCharacter::ALL.into_iter().map(|ch| {
        let is_selected = selected_char == ch;
        let label = character_name(tr, ch);
        let account = profile.account.clone();
        let tile_key = format!("{key_prefix}-char-{}", character_key(ch));
        let inner = match character_icon(ch) {
            Some(art) => el()
                .key("badge")
                .size(24.0, 24.0)
                .radius(avatar_shape_radius(active_shape, 24.0))
                .center()
                .fill(avatar_color_rgb(active_color))
                .a11y_hidden()
                .child(icon(art, 20.0).key("art").a11y_hidden()),
            None => el()
                .key("badge")
                .size(24.0, 24.0)
                .radius(12.0)
                .center()
                .fill(initials_bg)
                .a11y_hidden()
                .child(
                    text(user_initials.clone())
                        .key("initials")
                        .font(SMALL)
                        .color(p.avatar_text)
                        .a11y_hidden(),
                ),
        };
        let border = if is_selected { p.accent } else { p.hairline };
        let border_w = if is_selected { 2.0 } else { 1.0 };
        el().key(tile_key)
            .role("radio")
            .label(label)
            .help(label)
            .checked(is_selected)
            .size(32.0, 32.0)
            .shrink_by(0.0)
            .radius(9.0)
            .center()
            .fill(if is_selected {
                p.accent.alpha(0.14)
            } else {
                p.raised
            })
            .border(border_w, border)
            .hover(p.hairline)
            .on_press(move |s: &mut S| {
                let next = if ch == AvatarCharacter::Initials {
                    None
                } else {
                    Some(PresetAvatar {
                        character: ch,
                        color: active_color,
                        shape: active_shape,
                    })
                };
                s.view_state_mut()
                    .choose_default_avatar(account.clone(), next);
            })
            .child(inner)
    });

    let customization_controls = current.map(|preset| {
        let swatches = AvatarColor::ALL.into_iter().map(|c| {
            let is_selected = preset.color == c;
            let label = color_name(tr, c);
            let account = profile.account.clone();
            let swatch_key = format!("{key_prefix}-color-{}", color_key(c));
            el().key(swatch_key)
                .role("radio")
                .label(label)
                .help(label)
                .checked(is_selected)
                .size(28.0, 28.0)
                .shrink_by(0.0)
                .radius(14.0)
                .center()
                .fill(avatar_color_rgb(c))
                .border(
                    if is_selected { 2.0 } else { 1.0 },
                    if is_selected { p.text } else { p.hairline },
                )
                .on_press(move |s: &mut S| {
                    s.view_state_mut().choose_default_avatar(
                        account.clone(),
                        Some(PresetAvatar { color: c, ..preset }),
                    );
                })
                .children(is_selected.then(|| {
                    icon(&CHECK, 14.0)
                        .key("check")
                        .color(avatar_white())
                        .a11y_hidden()
                }))
        });

        let shapes = AvatarShape::ALL.into_iter().map(|shape| {
            let is_selected = preset.shape == shape;
            let label = shape_name(tr, shape);
            let account = profile.account.clone();
            let shape_btn_key = format!("{key_prefix}-shape-{}", shape_key(shape));
            choice(p, shape_btn_key, label, is_selected).on_press(move |s: &mut S| {
                s.view_state_mut()
                    .choose_default_avatar(account.clone(), Some(PresetAvatar { shape, ..preset }));
            })
        });

        let reset_label = t!(tr, "avatar.reset_initials");
        let reset_account = profile.account.clone();
        col()
            .key("customize")
            .w_full()
            .gap(8.0)
            .child(
                col()
                    .key("color-group")
                    .w_full()
                    .gap(4.0)
                    .child(
                        text(t!(tr, "avatar.color"))
                            .key("label")
                            .font(SMALL)
                            .color(p.text_muted)
                            .w_full()
                            .wrap_anywhere(),
                    )
                    .child(
                        row()
                            .key("colors")
                            .role("radiogroup")
                            .label(t!(tr, "avatar.color"))
                            .w_full()
                            .flex_wrap()
                            .gap(6.0)
                            .children(swatches),
                    ),
            )
            .child(
                col()
                    .key("shape-group")
                    .w_full()
                    .gap(4.0)
                    .child(
                        text(t!(tr, "avatar.shape"))
                            .key("label")
                            .font(SMALL)
                            .color(p.text_muted)
                            .w_full()
                            .wrap_anywhere(),
                    )
                    .child(choices("shapes", t!(tr, "avatar.shape")).children(shapes)),
            )
            .child(row().key("reset-row").w_full().flex_wrap().child({
                let initials_tile = format!("{key_prefix}-char-initials");
                small_button(p, reset_key, reset_label, reset_label, false).on_press(
                    move |s: &mut S, tx: &mut Tx| {
                        s.view_state_mut()
                            .choose_default_avatar(reset_account.clone(), None);
                        tx.focus_when_shown(initials_tile.clone(), tx.focus_visible());
                    },
                )
            }))
    });

    let showing_uploaded_photo = profile.has_custom_picture
        && profile
            .avatar_url
            .as_ref()
            .and_then(|url| v.media.pixels(url))
            .is_some();
    let uploaded_note = showing_uploaded_photo.then(|| {
        text(t!(tr, "avatar.uploaded_photo_active"))
            .key("uploaded-note")
            .role("status")
            .font(SMALL)
            .color(p.text_muted)
            .w_full()
            .wrap_anywhere()
    });

    col()
        .key(key_prefix)
        .w_full()
        .gap(6.0)
        .child(
            text(t!(tr, "avatar.character"))
                .key("title")
                .font(SMALL)
                .color(p.text_muted)
                .w_full()
                .wrap_anywhere(),
        )
        .children(uploaded_note)
        .child(
            row()
                .key("characters")
                .role("radiogroup")
                .label(t!(tr, "avatar.character"))
                .w_full()
                .flex_wrap()
                .gap(5.0)
                .children(char_tiles),
        )
        .children(customization_controls)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn relative_luminance(c: Color) -> f64 {
        let lin = |ch: f32| {
            let v = f64::from(ch);
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
    }

    fn contrast_ratio(a: Color, b: Color) -> f64 {
        let la = relative_luminance(a);
        let lb = relative_luminance(b);
        let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }

    /// Rune draws nothing for an icon it cannot read, so every character portrait is rasterized
    /// at both 32 px and 72 px here.
    #[test]
    fn every_character_svg_rasterizes_cleanly_at_32_and_72_px() {
        assert!(character_icon(AvatarCharacter::Initials).is_none());
        for ch in AvatarCharacter::CHARACTERS {
            let Some(art) = character_icon(ch) else {
                panic!("missing icon for {ch:?}");
            };
            assert_eq!(art.view_box(), Some([0.0, 0.0, art.view, art.view]));
            let svg = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {0} {0}" width="{0}" height="{0}">{1}</svg>"#,
                art.view, art.body
            );
            for size in [32_u32, 72_u32] {
                let options = rune::SvgRasterOptions::new(size);
                let drawn = rune::svg_rgba_with_options(svg.as_bytes(), &options);
                let (w, h, rgba) = drawn.unwrap_or_else(|e| panic!("{ch:?}@{size}: {e:?}"));
                assert_eq!((w, h), (size, size), "{ch:?}@{size}");
                let inked: Vec<(u32, u32)> = (0..h)
                    .flat_map(|y| (0..w).map(move |x| (x, y)))
                    .filter(|(x, y)| rgba[((y * w + x) * 4 + 3) as usize] > 128)
                    .collect();
                assert!(
                    inked.len() as u32 * 5 > w * h,
                    "{ch:?}@{size}: too little ink ({} of {})",
                    inked.len(),
                    w * h
                );
                let rows = inked.iter().map(|(_, y)| *y);
                let (top, bottom) = (rows.clone().min(), rows.max());
                let height = bottom.zip(top).map_or(0, |(b, t)| b - t + 1);
                assert!(
                    height * 10 >= h * 6,
                    "{ch:?}@{size}: height {height} of {h}"
                );
            }
        }
    }

    /// Verifies that the white check mark drawn inside the selected color swatch meets WCAG AA
    /// (>= 4.5:1) contrast on every curated avatar background color.
    #[test]
    fn every_curated_avatar_color_meets_wcag_aa_for_white_swatch_check() {
        for color in AvatarColor::ALL {
            let ratio = contrast_ratio(avatar_white(), avatar_color_rgb(color));
            assert!(
                ratio >= 4.5,
                "{color:?} contrast ratio with white check mark is {ratio:.2} (< 4.5)"
            );
        }
    }
}
