//! Piluz's dark palette and metrics.

use rune::{Color, TextStyle};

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
    pub danger: Color,
    pub code_bg: Color,
    pub mention_bg: Color,
    pub mention_text: Color,
    pub syntax_keyword: Color,
    pub syntax_string: Color,
    pub syntax_comment: Color,
    pub syntax_number: Color,
    pub syntax_function: Color,
    pub syntax_type: Color,
    pub syntax_builtin: Color,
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
        danger: Color::srgb(0xe5675e),
        code_bg: Color::srgb(0x13151a),
        mention_bg: Color::srgb(0x2b3460),
        mention_text: Color::srgb(0xc3d0ff),
        syntax_keyword: Color::srgb(0xc792ea),
        syntax_string: Color::srgb(0xc3e88d),
        syntax_comment: Color::srgb(0x697098),
        syntax_number: Color::srgb(0xf78c6c),
        syntax_function: Color::srgb(0x82aaff),
        syntax_type: Color::srgb(0xffcb6b),
        syntax_builtin: Color::srgb(0x89ddff),
    }
}

pub(crate) const RAIL_WIDTH: f32 = 64.0;
pub(crate) const SIDEBAR_WIDTH: f32 = 252.0;
pub(crate) const HEADER_HEIGHT: f32 = 52.0;
pub(crate) const STATUS_HEIGHT: f32 = 26.0;

/// Message images are scaled down to fit this box, in points.
pub(crate) const IMAGE_MAX: (f32, f32) = (480.0, 320.0);

pub(crate) const TITLE: TextStyle = TextStyle::new(15.0, 600.0);
pub(crate) const HEADING: TextStyle = TextStyle::new(14.0, 600.0);
pub(crate) const BODY: TextStyle = TextStyle::new(13.0, 400.0);
pub(crate) const SMALL: TextStyle = TextStyle::new(12.0, 400.0);
pub(crate) const SECTION: TextStyle = TextStyle::new(11.0, 600.0);
pub(crate) const MONOGRAM: TextStyle = TextStyle::new(16.0, 700.0);
pub(crate) const MONO: TextStyle = TextStyle::new(12.5, 400.0).mono();
pub(crate) const MONO_SMALL: TextStyle = TextStyle::new(11.0, 500.0).mono();
