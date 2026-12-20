//! Zune's dark palette and metrics.

use rune::Color;

pub(crate) struct Palette {
    pub window: Color,
    pub rail: Color,
    pub sidebar: Color,
    pub content: Color,
    pub raised: Color,
    pub hairline: Color,
    pub text: Color,
    pub text_muted: Color,
    pub text_faint: Color,
    pub accent: Color,
    pub accent_text: Color,
    pub skeleton: Color,
    pub online: Color,
    pub offline: Color,
    pub warning: Color,
}

pub(crate) fn dark() -> Palette {
    Palette {
        window: Color::srgb(0x101216),
        rail: Color::srgb(0x0b0c0f),
        sidebar: Color::srgb(0x15171c),
        content: Color::srgb(0x1a1d23),
        raised: Color::srgb(0x22262e),
        hairline: Color::srgb(0x2a2e37),
        text: Color::srgb(0xe6e8ec),
        text_muted: Color::srgb(0x9aa1ad),
        text_faint: Color::srgb(0x666d79),
        accent: Color::srgb(0x6c8cff),
        accent_text: Color::srgb(0x0b0c0f),
        skeleton: Color::srgb(0x252931),
        online: Color::srgb(0x4cc38a),
        offline: Color::srgb(0x7d8492),
        warning: Color::srgb(0xe0a84e),
    }
}

pub(crate) const RAIL_WIDTH: f32 = 64.0;
pub(crate) const SIDEBAR_WIDTH: f32 = 252.0;
pub(crate) const HEADER_HEIGHT: f32 = 52.0;
pub(crate) const STATUS_HEIGHT: f32 = 26.0;
