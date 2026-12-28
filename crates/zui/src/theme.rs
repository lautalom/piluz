//! Piluz's dark palette and metrics.
//!
//! Text colours meet WCAG 2.2 AA contrast (4.5:1) on every surface they are drawn on, raised
//! rows and cards included; `tests::palette_text_meets_wcag_aa` checks the pairs.

use rune::{Color, TextStyle};

pub(crate) struct Palette {
    pub window: Color,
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
    /// What a round avatar is filled with under the initials, while there is no image. `text` meets
    /// 4.5:1 on each.
    pub avatar_bg: [Color; 6],
}

pub(crate) fn dark() -> Palette {
    Palette {
        window: Color::srgb(0x101216),
        sidebar: Color::srgb(0x15171c),
        content: Color::srgb(0x1a1d23),
        raised: Color::srgb(0x22262e),
        hairline: Color::srgb(0x2a2e37),
        text: Color::srgb(0xe6e8ec),
        // `text_faint` was #666d79 (2.91:1 on `raised`); `text_muted` moved up with it so the two
        // stay distinct.
        text_muted: Color::srgb(0xa8aeb9),
        text_faint: Color::srgb(0x9097a4),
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
        // Was #697098 (3.80:1 on `code_bg`).
        syntax_comment: Color::srgb(0x8b93c4),
        syntax_number: Color::srgb(0xf78c6c),
        syntax_function: Color::srgb(0x82aaff),
        syntax_type: Color::srgb(0xffcb6b),
        syntax_builtin: Color::srgb(0x89ddff),
        avatar_bg: [0x3b4a8c, 0x7a3b5e, 0x2f6650, 0x7a4a2a, 0x2b5f78, 0x5b4590].map(Color::srgb),
    }
}

/// Width of the sidebar until the user drags its edge.
pub(crate) const SIDEBAR_WIDTH: f32 = 252.0;
/// The most of the window's width the sidebar takes, however wide the user made it.
pub(crate) const SIDEBAR_MAX_FRACTION: f32 = 0.45;
/// The narrowest and widest the user can make the sidebar and the Inbox's list. At 180 points the
/// sidebar's header still has room for its three buttons and the start of the Organization's name.
pub(crate) const PANE_MIN_WIDTH: f32 = 180.0;
pub(crate) const PANE_MAX_WIDTH: f32 = 480.0;
/// What widening the sidebar or the Inbox's list leaves for the pane beside it: enough for a
/// message's sender, time, and actions on one line.
pub(crate) const CONVERSATION_MIN_WIDTH: f32 = 420.0;
pub(crate) const HEADER_HEIGHT: f32 = 52.0;
/// Width of the Inbox's list beside the open Direct Message, until the user drags its edge.
pub(crate) const DM_LIST_WIDTH: f32 = 260.0;
/// From this pane width on, the Inbox shows its list and the open Direct Message side by side.
pub(crate) const DM_SPLIT_MIN_WIDTH: f32 = 680.0;
/// Below this window width the sidebar and the Conversation take turns.
pub(crate) const NARROW_WINDOW: f32 = 700.0;
/// Below this pane width the Conversation header puts the search field on a second line.
pub(crate) const COMPACT_HEADER: f32 = 600.0;
pub(crate) const STATUS_HEIGHT: f32 = 28.0;

/// Message images are scaled down to fit this box, in points.
pub(crate) const IMAGE_MAX: (f32, f32) = (480.0, 320.0);

pub(crate) const TITLE: TextStyle = TextStyle::new(15.0, 600.0);
pub(crate) const HEADING: TextStyle = TextStyle::new(14.0, 600.0);
pub(crate) const BODY: TextStyle = TextStyle::new(13.0, 400.0);
pub(crate) const BODY_STRONG: TextStyle = TextStyle::new(13.0, 600.0);
pub(crate) const SMALL: TextStyle = TextStyle::new(12.0, 400.0);
pub(crate) const SECTION: TextStyle = TextStyle::new(11.0, 600.0);
pub(crate) const MONO: TextStyle = TextStyle::new(12.5, 400.0).mono();
pub(crate) const MONO_SMALL: TextStyle = TextStyle::new(11.0, 500.0).mono();

#[cfg(test)]
mod tests {
    use super::*;

    fn contrast(a: Color, b: Color) -> f32 {
        let (la, lb) = (a.luminance() + 0.05, b.luminance() + 0.05);
        la.max(lb) / la.min(lb)
    }

    #[test]
    fn palette_text_meets_wcag_aa() {
        let p = dark();
        let surfaces = [
            ("window", p.window),
            ("sidebar", p.sidebar),
            ("content", p.content),
            ("raised", p.raised),
            ("hairline (hover)", p.hairline),
            ("code_bg", p.code_bg),
        ];
        let texts = [
            ("text", p.text),
            ("text_muted", p.text_muted),
            ("text_faint", p.text_faint),
            ("warning", p.warning),
            ("online", p.online),
        ];
        let mut pairs: Vec<(&str, Color, &str, Color)> = Vec::new();
        for (fg_name, fg) in texts {
            for (bg_name, bg) in surfaces {
                pairs.push((fg_name, fg, bg_name, bg));
            }
        }
        // Error text and links are drawn on panes and raised cards, never on hover fills.
        for (fg_name, fg) in [("danger", p.danger), ("accent", p.accent)] {
            for (bg_name, bg) in &surfaces[..4] {
                pairs.push((fg_name, fg, bg_name, *bg));
            }
        }
        pairs.push(("accent_text", p.accent_text, "accent", p.accent));
        for bg in p.avatar_bg {
            pairs.push(("text", p.text, "avatar", bg));
        }
        pairs.push(("mention_text", p.mention_text, "mention_bg", p.mention_bg));
        for (name, c) in [
            ("syntax_keyword", p.syntax_keyword),
            ("syntax_string", p.syntax_string),
            ("syntax_comment", p.syntax_comment),
            ("syntax_number", p.syntax_number),
            ("syntax_function", p.syntax_function),
            ("syntax_type", p.syntax_type),
            ("syntax_builtin", p.syntax_builtin),
        ] {
            pairs.push((name, c, "code_bg", p.code_bg));
        }
        let failing: Vec<String> = pairs
            .iter()
            .filter(|(_, fg, _, bg)| contrast(*fg, *bg) < 4.5)
            .map(|(f, fg, b, bg)| format!("{f} on {b}: {:.2}:1", contrast(*fg, *bg)))
            .collect();
        assert!(failing.is_empty(), "below 4.5:1: {failing:#?}");
    }
}
