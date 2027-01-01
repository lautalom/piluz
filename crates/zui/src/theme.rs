//! Piluz's light and dark palettes and layout metrics.
//!
//! Text colours meet WCAG 2.2 AA contrast (4.5:1) on every surface they are drawn on, raised
//! rows and cards included; `tests::palette_text_meets_wcag_aa` checks every preset in both light
//! and dark mode.

use rune::{Color, El, TextStyle};
use zmodel::{BackgroundStrength, BackgroundStyle, ThemeMode, ThemePreset, UserPreferences};

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Palette {
    pub is_dark: bool,
    pub window: Color,
    pub sidebar: Color,
    pub content: Color,
    /// Translucent or solid fill for the main sidebar pane (transparent over a wallpaper).
    pub pane_sidebar: Color,
    /// Translucent or solid fill for the main content pane (transparent over a wallpaper).
    pub pane_content: Color,
    /// Fill for inactive rows inside the sidebar (`Color::TRANSPARENT` over a wallpaper so the
    /// background shows through, solid `sidebar` otherwise).
    pub row_sidebar: Color,
    /// Fill for inactive rows inside the content/DM list (`Color::TRANSPARENT` over a wallpaper,
    /// solid `content` otherwise).
    pub row_content: Color,
    /// Backdrop blur sigma for main panes when a custom wallpaper image is active.
    pub pane_blur: f32,
    pub raised: Color,
    pub hairline: Color,
    pub text: Color,
    pub text_muted: Color,
    pub text_faint: Color,
    pub accent: Color,
    pub accent_text: Color,
    pub selection: Color,
    pub backdrop: Color,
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
    /// What a round avatar is filled with under the initials, while there is no image.
    /// `avatar_text` meets 4.5:1 on each.
    pub avatar_bg: [Color; 6],
    /// Text color drawn over [`Self::avatar_bg`].
    pub avatar_text: Color,
    /// Fill for the active row in the sidebar.
    pub active_row: Color,
    /// Optional 3-point luminous left bar drawn on the active sidebar row.
    pub active_edge: Option<Color>,
    /// Fill and ink for unread count badges in the sidebar and Inbox.
    pub badge_bg: Color,
    pub badge_text: Color,
    /// Subtle resting border on the composer input.
    pub composer_border: Color,
    /// Whether the window renders a 2-point atmosphere gradient rim along its top edge.
    pub has_prism_rim: bool,
    /// Three ambient colors `(primary, secondary, highlight)` that drive procedural window
    /// backgrounds, the top prism rim, and theme picker previews.
    pub atmosphere: [Color; 3],
}

impl Palette {
    /// Applies [`Self::pane_blur`] to `el` when a frosted wallpaper backdrop is active.
    pub(crate) fn apply_pane_blur(&self, el: El) -> El {
        if self.pane_blur > 0.0 {
            el.backdrop_blur(self.pane_blur)
        } else {
            el
        }
    }

    /// Styles a sidebar navigation row's active or inactive fill, hover state, and optional accent
    /// edge.
    pub(crate) fn apply_active_row(&self, el: El, active: bool) -> El {
        let el = el
            .fill(if active {
                self.active_row
            } else {
                self.row_sidebar
            })
            .hover(if active { self.active_row } else { self.raised });
        match (active, self.active_edge) {
            (true, Some(edge)) => el.border_sides([0.0, 0.0, 0.0, 3.0], edge),
            _ => el,
        }
    }

    /// Returns a copy with translucent main pane fills so a window background shows through while
    /// modals, menus, and raised cards remain opaque.
    pub(crate) fn with_background(
        mut self,
        style: BackgroundStyle,
        strength: BackgroundStrength,
        has_custom_pixels: bool,
    ) -> Self {
        if !style.is_active(has_custom_pixels) {
            return self;
        }
        // Custom photos can contain pure white or pure black patches behind panes. Because GPU
        // alpha blending runs in linear space, dark panes need higher opacity over white than light
        // panes need over black to keep luminance low enough for WCAG AA (4.5:1).
        let (sidebar_alpha, content_alpha, blur, boost) =
            match (style, strength, self.is_dark, self.has_prism_rim) {
                (BackgroundStyle::Custom, BackgroundStrength::Subtle, true, _) => {
                    (0.97, 0.965, 8.0, 0.35)
                }
                (BackgroundStyle::Custom, BackgroundStrength::Balanced, true, _) => {
                    (0.955, 0.95, 6.0, 0.50)
                }
                (BackgroundStyle::Custom, BackgroundStrength::Vivid, true, _) => {
                    (0.90, 0.88, 4.0, 0.55)
                }
                (BackgroundStyle::Custom, BackgroundStrength::Subtle, false, _) => {
                    (0.93, 0.91, 8.0, 0.25)
                }
                (BackgroundStyle::Custom, BackgroundStrength::Balanced, false, _) => {
                    (0.88, 0.85, 6.0, 0.38)
                }
                (BackgroundStyle::Custom, BackgroundStrength::Vivid, false, _) => {
                    (0.80, 0.76, 4.0, 0.45)
                }
                // Preserve Default's light procedural opacities, and add a light text boost in
                // dark mode so sRGB-encoded Mesh pixels keep every status/link color >= 4.5:1.
                (_, BackgroundStrength::Subtle, true, false) => (0.91, 0.88, 0.0, 0.14),
                (_, BackgroundStrength::Balanced, true, false) => (0.86, 0.83, 0.0, 0.30),
                (_, BackgroundStrength::Vivid, true, false) => (0.74, 0.68, 0.0, 0.38),
                (_, BackgroundStrength::Subtle, false, false) => (0.90, 0.86, 0.0, 0.0),
                (_, BackgroundStrength::Balanced, false, false) => (0.82, 0.76, 0.0, 0.0),
                (_, BackgroundStrength::Vivid, false, false) => (0.72, 0.64, 0.0, 0.0),
                (_, BackgroundStrength::Subtle, true, true) => (0.92, 0.89, 0.0, 0.22),
                (_, BackgroundStrength::Balanced, true, true) => (0.87, 0.84, 0.0, 0.42),
                (_, BackgroundStrength::Vivid, true, true) => (0.76, 0.70, 0.0, 0.48),
                (_, BackgroundStrength::Subtle, false, true) => (0.88, 0.82, 0.0, 0.12),
                (_, BackgroundStrength::Balanced, false, true) => (0.78, 0.70, 0.0, 0.26),
                (_, BackgroundStrength::Vivid, false, true) => (0.62, 0.52, 0.0, 0.34),
            };
        self.pane_sidebar = self.sidebar.alpha(sidebar_alpha);
        self.pane_content = self.content.alpha(content_alpha);
        self.row_sidebar = Color::TRANSPARENT;
        self.row_content = Color::TRANSPARENT;
        self.pane_blur = blur;
        if boost > 0.0 {
            let pole = if self.is_dark {
                Color::WHITE
            } else {
                Color::BLACK
            };
            self.text_muted = mix_color(self.text_muted, self.text, boost);
            self.text_faint = mix_color(self.text_faint, self.text, boost + 0.15);
            self.accent = mix_color(self.accent, pole, boost * 0.60);
            self.danger = mix_color(self.danger, pole, boost * 0.60);
            self.warning = mix_color(self.warning, pole, boost * 0.50);
            self.online = mix_color(self.online, pole, boost * 0.50);
        }
        self
    }
}

fn mix_color(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    Color {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a,
    }
}

fn composite_over(fg: Color, bg: Color) -> Color {
    let a = fg.a.clamp(0.0, 1.0);
    Color {
        r: fg.r * a + bg.r * (1.0 - a),
        g: fg.g * a + bg.g * (1.0 - a),
        b: fg.b * a + bg.b * (1.0 - a),
        a: 1.0,
    }
}

pub(crate) fn contrast_ratio(a: Color, b: Color) -> f32 {
    let (la, lb) = (a.luminance() + 0.05, b.luminance() + 0.05);
    la.max(lb) / la.min(lb)
}

/// Least contrast of text against what it is drawn on (WCAG 2.2 AA).
const MIN_CONTRAST: f32 = 4.5;

/// The sidebar pane over the part of a window background that is worst for text, when the pane is
/// translucent.
fn worst_sidebar_pane(p: &Palette) -> Option<Color> {
    (p.pane_sidebar.a < 1.0).then(|| {
        // Only a custom image is blurred, and it can have any color. The patterns mix the window's
        // color with those of the atmosphere, so none of their pixels is brighter than the
        // brightest of these. A mix can be darker than all of them, though.
        let worst_under = match (p.is_dark, p.pane_blur > 0.0) {
            (true, true) => Color::WHITE,
            (true, false) => p.atmosphere.into_iter().fold(p.window, |brightest, c| {
                if c.luminance() > brightest.luminance() {
                    c
                } else {
                    brightest
                }
            }),
            (false, _) => Color::BLACK,
        };
        composite_over(p.pane_sidebar, worst_under)
    })
}

fn min_contrast(ink: Color, surfaces: &[Color]) -> f32 {
    surfaces
        .iter()
        .map(|&bg| contrast_ratio(ink, bg))
        .fold(f32::INFINITY, f32::min)
}

/// Moves `color` towards `text` only as far as it takes to read it on every one of `surfaces`.
fn legible_on(color: Color, text: Color, surfaces: &[Color]) -> Color {
    if min_contrast(color, surfaces) >= MIN_CONTRAST {
        return color;
    }
    if min_contrast(text, surfaces) < MIN_CONTRAST {
        return text;
    }
    let mut lo = 0.0_f32;
    let mut hi = 1.0_f32;
    for _ in 0..16 {
        let mid = 0.5 * (lo + hi);
        if min_contrast(mix_color(color, text, mid), surfaces) >= MIN_CONTRAST {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    mix_color(color, text, hi)
}

/// Adjusts a Channel's color so it remains legible (WCAG 2.2 AA, >= 4.5:1) when used as text on
/// the sidebar's resting, hover, and active surfaces, including translucent panes over a window
/// background.
pub(crate) fn legible_channel_color(color: Color, p: &Palette) -> Color {
    let surfaces: Vec<Color> = [p.sidebar, p.raised, p.active_row]
        .into_iter()
        .chain(worst_sidebar_pane(p))
        .collect();
    legible_on(color, p.text, &surfaces)
}

/// The tints and inks of a Channel drawn as a card in the sidebar.
///
/// The card's fill lies under both parts and the header adds its own on top, so the header is
/// always the stronger tint. Every text color of [`Self::header`] and [`Self::topics`] meets WCAG
/// 2.2 AA on the rows of that part, at rest, hovered, and active.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ChannelCard {
    /// Translucent fill of the whole card, and all there is behind its Topics.
    pub fill: Color,
    pub border: Color,
    /// The palette for the Channel's header, whose `row_sidebar` is the header's own fill.
    pub header: Palette,
    /// The palette for everything under the header.
    pub topics: Palette,
    /// The Channel's color, legible as text on the header.
    pub marker: Color,
}

impl ChannelCard {
    /// The card of a Channel with `color`, or a neutral one without. A `muted` Channel has half
    /// the tint.
    pub(crate) fn new(color: Option<Color>, muted: bool, p: &Palette) -> Self {
        let color = color.unwrap_or(p.text_muted);
        // Colors are linear: on a dark pane, a light color needs far less opacity than a dark one
        // for the same tint.
        let (header, topics) = if p.is_dark {
            let header = (0.055 / color.luminance().max(0.001)).min(0.16);
            (header, header * 0.4)
        } else {
            (0.34, 0.14)
        };
        // Over a busy window background there can be little contrast to spare, so the tints give
        // way until the plain text color can be read.
        let mut scale = 1.0_f32;
        while scale > 0.2 && !Self::tinted(color, header * scale, topics * scale, p).is_legible(p) {
            scale -= 0.1;
        }
        if muted {
            scale *= 0.5;
        }
        let mut card = Self::tinted(color, header * scale, topics * scale, p);
        for part in [CardPart::Header, CardPart::Topics] {
            let surfaces = card.surfaces(part, p);
            let inks = card.palette_mut(part);
            for ink in [
                &mut inks.text_muted,
                &mut inks.text_faint,
                &mut inks.warning,
            ] {
                *ink = legible_on(*ink, p.text, &surfaces);
            }
            if part == CardPart::Header {
                card.marker = legible_on(color, p.text, &surfaces);
            }
        }
        card
    }

    fn tinted(color: Color, header: f32, topics: f32, p: &Palette) -> Self {
        // Hover colors are drawn over the fill of the row, so a translucent one keeps the tint.
        let raised = p.text.alpha(if p.is_dark { 0.035 } else { 0.08 });
        let part = |row: Color, tint: f32| Palette {
            row_sidebar: row,
            raised,
            active_row: mix_color(p.active_row, color, tint),
            active_edge: Some(p.active_edge.unwrap_or(p.accent)),
            ..*p
        };
        Self {
            fill: color.alpha(topics),
            border: mix_color(p.hairline, color, 0.35),
            header: part(color.alpha(header), header),
            topics: part(Color::TRANSPARENT, topics),
            marker: color,
        }
    }

    fn is_legible(&self, p: &Palette) -> bool {
        [CardPart::Header, CardPart::Topics]
            .iter()
            .all(|&part| min_contrast(p.text, &self.surfaces(part, p)) >= MIN_CONTRAST)
    }

    fn palette_mut(&mut self, part: CardPart) -> &mut Palette {
        match part {
            CardPart::Header => &mut self.header,
            CardPart::Topics => &mut self.topics,
        }
    }

    /// Every opaque color a row of `part` can have behind its text in the sidebar of `p`.
    fn surfaces(&self, part: CardPart, p: &Palette) -> Vec<Color> {
        let mut out = Vec::with_capacity(5);
        for pane in [Some(p.sidebar), worst_sidebar_pane(p)]
            .into_iter()
            .flatten()
        {
            out.extend(self.rows_over(part, pane));
        }
        out
    }

    /// A row of `part` over an opaque `pane`: at rest, hovered, and active.
    fn rows_over(&self, part: CardPart, pane: Color) -> [Color; 3] {
        let rows = match part {
            CardPart::Header => &self.header,
            CardPart::Topics => &self.topics,
        };
        let rest = composite_over(rows.row_sidebar, composite_over(self.fill, pane));
        [rest, composite_over(rows.raised, rest), rows.active_row]
    }
}

/// The parts of a [`ChannelCard`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CardPart {
    Header,
    Topics,
}

/// Whether `prefs` resolves to dark mode given the OS `system_dark` polarity.
pub(crate) fn is_dark(prefs: &UserPreferences, system_dark: bool) -> bool {
    match prefs.theme_mode {
        ThemeMode::Dark => true,
        ThemeMode::Light => false,
        ThemeMode::System => system_dark,
    }
}

/// Resolves the active [`Palette`] for `prefs`, `system_dark`, and whether a custom background
/// image is decoded and ready.
pub(crate) fn resolve(
    prefs: &UserPreferences,
    system_dark: bool,
    has_custom_background: bool,
) -> Palette {
    let dark_mode = is_dark(prefs, system_dark);
    palette(prefs.theme_preset, dark_mode).with_background(
        prefs.background,
        prefs.background_strength,
        has_custom_background,
    )
}

/// Returns the default dark palette (Piluz's original dark theme).
#[cfg(test)]
pub(crate) fn dark() -> Palette {
    palette(ThemePreset::Default, true)
}

/// Returns the solid [`Palette`] for `preset` in dark or light mode.
pub(crate) fn palette(preset: ThemePreset, dark_mode: bool) -> Palette {
    match (preset, dark_mode) {
        (ThemePreset::Default, true) => default_dark(),
        (ThemePreset::Default, false) => default_light(),
        (ThemePreset::Paper, true) => paper_dark(),
        (ThemePreset::Paper, false) => paper_light(),
        (ThemePreset::Grove, true) => grove_dark(),
        (ThemePreset::Grove, false) => grove_light(),
        (ThemePreset::Ocean, true) => ocean_dark(),
        (ThemePreset::Ocean, false) => ocean_light(),
        (ThemePreset::Ember, true) => ember_dark(),
        (ThemePreset::Ember, false) => ember_light(),
        (ThemePreset::Iris, true) => iris_dark(),
        (ThemePreset::Iris, false) => iris_light(),
    }
}

fn default_dark() -> Palette {
    let sidebar = Color::srgb(0x15171c);
    let content = Color::srgb(0x1a1d23);
    let text = Color::srgb(0xe6e8ec);
    let accent = Color::srgb(0x6c8cff);
    Palette {
        is_dark: true,
        window: Color::srgb(0x101216),
        sidebar,
        content,
        pane_sidebar: sidebar,
        pane_content: content,
        row_sidebar: sidebar,
        row_content: content,
        pane_blur: 0.0,
        raised: Color::srgb(0x22262e),
        hairline: Color::srgb(0x2a2e37),
        text,
        // `text_faint` was #666d79 (2.91:1 on `raised`); `text_muted` moved up with it so the two
        // stay distinct.
        text_muted: Color::srgb(0xa8aeb9),
        text_faint: Color::srgb(0x9097a4),
        accent,
        accent_text: Color::srgb(0x0b0c0f),
        selection: accent.alpha(0.28),
        backdrop: Color::BLACK.alpha(0.4),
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
        avatar_text: text,
        active_row: Color::srgb(0x22262e),
        active_edge: None,
        badge_bg: Color::srgb(0x22262e),
        badge_text: Color::srgb(0xa8aeb9),
        composer_border: Color::TRANSPARENT,
        has_prism_rim: false,
        atmosphere: [0x6c8cff, 0x2b3460, 0x4cc38a].map(Color::srgb),
    }
}

fn default_light() -> Palette {
    let sidebar = Color::srgb(0xf3f5f8);
    let content = Color::srgb(0xffffff);
    let accent = Color::srgb(0x2c56d6);
    Palette {
        is_dark: false,
        window: Color::srgb(0xe7ebf0),
        sidebar,
        content,
        pane_sidebar: sidebar,
        pane_content: content,
        row_sidebar: sidebar,
        row_content: content,
        pane_blur: 0.0,
        raised: Color::srgb(0xe8ecf2),
        hairline: Color::srgb(0xd4dbe5),
        text: Color::srgb(0x141820),
        text_muted: Color::srgb(0x414957),
        text_faint: Color::srgb(0x4d5666),
        accent,
        accent_text: Color::srgb(0xffffff),
        selection: accent.alpha(0.22),
        backdrop: Color::BLACK.alpha(0.30),
        skeleton: Color::srgb(0xdde2ea),
        online: Color::srgb(0x16653e),
        offline: Color::srgb(0x5c6473),
        warning: Color::srgb(0x7d4c00),
        danger: Color::srgb(0xb82420),
        code_bg: Color::srgb(0xf2f4f8),
        mention_bg: Color::srgb(0xdde5ff),
        mention_text: Color::srgb(0x1e3a99),
        syntax_keyword: Color::srgb(0x7a28a6),
        syntax_string: Color::srgb(0x1c6936),
        syntax_comment: Color::srgb(0x535d6e),
        syntax_number: Color::srgb(0xa83b0f),
        syntax_function: Color::srgb(0x1d4db8),
        syntax_type: Color::srgb(0x804d00),
        syntax_builtin: Color::srgb(0x0b6378),
        avatar_bg: [0x33478c, 0x7d325c, 0x24664b, 0x7d4621, 0x1f5c78, 0x563d8c].map(Color::srgb),
        avatar_text: Color::srgb(0xffffff),
        active_row: Color::srgb(0xe8ecf2),
        active_edge: None,
        badge_bg: Color::srgb(0xe8ecf2),
        badge_text: Color::srgb(0x414957),
        composer_border: Color::TRANSPARENT,
        has_prism_rim: false,
        atmosphere: [0x2c56d6, 0xdde5ff, 0x16653e].map(Color::srgb),
    }
}

fn paper_dark() -> Palette {
    let sidebar = Color::srgb(0x262014);
    let content = Color::srgb(0x30291a);
    let text = Color::srgb(0xfcf4e3);
    let accent = Color::srgb(0xf5cf47);
    let hairline = Color::srgb(0x574a30);
    let mention_bg = Color::srgb(0x5e4a14);
    let mention_text = Color::srgb(0xfff0bd);
    Palette {
        is_dark: true,
        window: Color::srgb(0x1a150c),
        sidebar,
        content,
        pane_sidebar: sidebar,
        pane_content: content,
        row_sidebar: sidebar,
        row_content: content,
        pane_blur: 0.0,
        raised: Color::srgb(0x423824),
        hairline,
        text,
        text_muted: Color::srgb(0xe3d5b8),
        text_faint: Color::srgb(0xd4c3a1),
        accent,
        accent_text: Color::srgb(0x171205),
        selection: accent.alpha(0.32),
        backdrop: Color::BLACK.alpha(0.45),
        skeleton: Color::srgb(0x473d27),
        online: Color::srgb(0x7ee694),
        offline: Color::srgb(0xb8a88a),
        warning: Color::srgb(0xffd263),
        danger: Color::srgb(0xff9485),
        code_bg: Color::srgb(0x1f1a0f),
        mention_bg,
        mention_text,
        syntax_keyword: Color::srgb(0xf2a3e3),
        syntax_string: Color::srgb(0xcfed87),
        syntax_comment: Color::srgb(0xc2b293),
        syntax_number: Color::srgb(0xffac6b),
        syntax_function: Color::srgb(0x94c8ff),
        syntax_type: Color::srgb(0xffe075),
        syntax_builtin: Color::srgb(0x82e8da),
        avatar_bg: [0x7d4c1c, 0x7a343b, 0x3b633c, 0x4b427d, 0x265c6b, 0x6e3f24].map(Color::srgb),
        avatar_text: text,
        active_row: Color::srgb(0x4d3d1c),
        active_edge: Some(accent),
        badge_bg: mention_bg,
        badge_text: mention_text,
        composer_border: hairline,
        has_prism_rim: true,
        atmosphere: [0xf7c948, 0xe05d2b, 0x5271ff].map(Color::srgb),
    }
}

fn paper_light() -> Palette {
    let sidebar = Color::srgb(0xe6d7ab);
    let content = Color::srgb(0xfcf6e3);
    let accent = Color::srgb(0x734500);
    let hairline = Color::srgb(0xd1be8e);
    let mention_bg = Color::srgb(0xf5da9e);
    let mention_text = Color::srgb(0x523000);
    Palette {
        is_dark: false,
        window: Color::srgb(0xd9c796),
        sidebar,
        content,
        pane_sidebar: sidebar,
        pane_content: content,
        row_sidebar: sidebar,
        row_content: content,
        pane_blur: 0.0,
        raised: Color::srgb(0xede1bd),
        hairline,
        text: Color::srgb(0x211708),
        text_muted: Color::srgb(0x45341b),
        text_faint: Color::srgb(0x523e22),
        accent,
        accent_text: Color::srgb(0xffffff),
        selection: accent.alpha(0.24),
        backdrop: Color::BLACK.alpha(0.32),
        skeleton: Color::srgb(0xd9c798),
        online: Color::srgb(0x0c4f2a),
        offline: Color::srgb(0x5c4a2e),
        warning: Color::srgb(0x693b00),
        danger: Color::srgb(0x8f120a),
        code_bg: Color::srgb(0xf2e7c9),
        mention_bg,
        mention_text,
        syntax_keyword: Color::srgb(0x6e1f7d),
        syntax_string: Color::srgb(0x1b5724),
        syntax_comment: Color::srgb(0x57462d),
        syntax_number: Color::srgb(0x942c08),
        syntax_function: Color::srgb(0x174194),
        syntax_type: Color::srgb(0x6e3d00),
        syntax_builtin: Color::srgb(0x0a5461),
        avatar_bg: [0x824414, 0x7d2934, 0x2a5c32, 0x453b82, 0x1d5469, 0x6e371b].map(Color::srgb),
        avatar_text: Color::srgb(0xffffff),
        active_row: Color::srgb(0xf7e7be),
        active_edge: Some(accent),
        badge_bg: mention_bg,
        badge_text: mention_text,
        composer_border: hairline,
        has_prism_rim: true,
        atmosphere: [0xe69f22, 0xd44b1e, 0x2952a3].map(Color::srgb),
    }
}

fn grove_dark() -> Palette {
    let sidebar = Color::srgb(0x081e16);
    let content = Color::srgb(0x0d2b20);
    let text = Color::srgb(0xe6faf0);
    let accent = Color::srgb(0x57f5a6);
    let hairline = Color::srgb(0x215743);
    let mention_bg = Color::srgb(0x12543a);
    let mention_text = Color::srgb(0xc7ffe3);
    Palette {
        is_dark: true,
        window: Color::srgb(0x04120d),
        sidebar,
        content,
        pane_sidebar: sidebar,
        pane_content: content,
        row_sidebar: sidebar,
        row_content: content,
        pane_blur: 0.0,
        raised: Color::srgb(0x164030),
        hairline,
        text,
        text_muted: Color::srgb(0xa8dbbe),
        text_faint: Color::srgb(0x96cbb0),
        accent,
        accent_text: Color::srgb(0x04140c),
        selection: accent.alpha(0.30),
        backdrop: Color::BLACK.alpha(0.45),
        skeleton: Color::srgb(0x1b4736),
        online: Color::srgb(0x63ffa8),
        offline: Color::srgb(0x7eb09a),
        warning: Color::srgb(0xfcd05b),
        danger: Color::srgb(0xff949e),
        code_bg: Color::srgb(0x061711),
        mention_bg,
        mention_text,
        syntax_keyword: Color::srgb(0xf09ef7),
        syntax_string: Color::srgb(0xb8fa82),
        syntax_comment: Color::srgb(0x88bfa6),
        syntax_number: Color::srgb(0xff9c85),
        syntax_function: Color::srgb(0x78e8ff),
        syntax_type: Color::srgb(0xffe066),
        syntax_builtin: Color::srgb(0x6ef7d2),
        avatar_bg: [0x1c6345, 0x6b2e66, 0x225c6e, 0x73491c, 0x3b4885, 0x2d6134].map(Color::srgb),
        avatar_text: text,
        active_row: Color::srgb(0x134a35),
        active_edge: Some(accent),
        badge_bg: mention_bg,
        badge_text: mention_text,
        composer_border: hairline,
        has_prism_rim: true,
        atmosphere: [0x3ef79b, 0xeb6bff, 0xfcd32d].map(Color::srgb),
    }
}

fn grove_light() -> Palette {
    let sidebar = Color::srgb(0xc4e4d1);
    let content = Color::srgb(0xf0fbf4);
    let accent = Color::srgb(0x0a6337);
    let hairline = Color::srgb(0xa4cfb6);
    let mention_bg = Color::srgb(0xb0ebd0);
    let mention_text = Color::srgb(0x054526);
    Palette {
        is_dark: false,
        window: Color::srgb(0xb0d6c0),
        sidebar,
        content,
        pane_sidebar: sidebar,
        pane_content: content,
        row_sidebar: sidebar,
        row_content: content,
        pane_blur: 0.0,
        raised: Color::srgb(0xd4ecde),
        hairline,
        text: Color::srgb(0x082114),
        text_muted: Color::srgb(0x1f4733),
        text_faint: Color::srgb(0x2a543e),
        accent,
        accent_text: Color::srgb(0xffffff),
        selection: accent.alpha(0.24),
        backdrop: Color::BLACK.alpha(0.32),
        skeleton: Color::srgb(0xb6dbc6),
        online: Color::srgb(0x09522d),
        offline: Color::srgb(0x375e4a),
        warning: Color::srgb(0x693b00),
        danger: Color::srgb(0xa31922),
        code_bg: Color::srgb(0xd9efe2),
        mention_bg,
        mention_text,
        syntax_keyword: Color::srgb(0x751b8c),
        syntax_string: Color::srgb(0x105727),
        syntax_comment: Color::srgb(0x345745),
        syntax_number: Color::srgb(0x9c2e0a),
        syntax_function: Color::srgb(0x124799),
        syntax_type: Color::srgb(0x6b3d00),
        syntax_builtin: Color::srgb(0x065466),
        avatar_bg: [0x145e3e, 0x732668, 0x1a5469, 0x734214, 0x324082, 0x265c2d].map(Color::srgb),
        avatar_text: Color::srgb(0xffffff),
        active_row: Color::srgb(0xdcf5e6),
        active_edge: Some(accent),
        badge_bg: mention_bg,
        badge_text: mention_text,
        composer_border: hairline,
        has_prism_rim: true,
        atmosphere: [0x10b369, 0xc44ae3, 0xe09f10].map(Color::srgb),
    }
}

fn ocean_dark() -> Palette {
    let sidebar = Color::srgb(0x07172e);
    let content = Color::srgb(0x0b2242);
    let text = Color::srgb(0xe8f5ff);
    let accent = Color::srgb(0x42dcff);
    let hairline = Color::srgb(0x204b85);
    let mention_bg = Color::srgb(0x0c4575);
    let mention_text = Color::srgb(0xc7f4ff);
    Palette {
        is_dark: true,
        window: Color::srgb(0x030d1c),
        sidebar,
        content,
        pane_sidebar: sidebar,
        pane_content: content,
        row_sidebar: sidebar,
        row_content: content,
        pane_blur: 0.0,
        raised: Color::srgb(0x143663),
        hairline,
        text,
        text_muted: Color::srgb(0xaed2f5),
        text_faint: Color::srgb(0x9cc4eb),
        accent,
        accent_text: Color::srgb(0x03111f),
        selection: accent.alpha(0.32),
        backdrop: Color::BLACK.alpha(0.45),
        skeleton: Color::srgb(0x193f70),
        online: Color::srgb(0x52f2b5),
        offline: Color::srgb(0x7fa5cc),
        warning: Color::srgb(0xffcc66),
        danger: Color::srgb(0xff9699),
        code_bg: Color::srgb(0x051224),
        mention_bg,
        mention_text,
        syntax_keyword: Color::srgb(0xc8a3ff),
        syntax_string: Color::srgb(0x8ff5b5),
        syntax_comment: Color::srgb(0x8bb4db),
        syntax_number: Color::srgb(0xff9e82),
        syntax_function: Color::srgb(0x63d6ff),
        syntax_type: Color::srgb(0xffd978),
        syntax_builtin: Color::srgb(0x59f7e8),
        avatar_bg: [0x145385, 0x453b8c, 0x7a2f59, 0x176359, 0x784422, 0x1f4980].map(Color::srgb),
        avatar_text: text,
        active_row: Color::srgb(0x0f3c6e),
        active_edge: Some(accent),
        badge_bg: mention_bg,
        badge_text: mention_text,
        composer_border: hairline,
        has_prism_rim: true,
        atmosphere: [0x2ee0ff, 0x3b82f6, 0x26e8c8].map(Color::srgb),
    }
}

fn ocean_light() -> Palette {
    let sidebar = Color::srgb(0xc2e2fa);
    let content = Color::srgb(0xeef7ff);
    let accent = Color::srgb(0x045d78);
    let hairline = Color::srgb(0xa3cbf0);
    let mention_bg = Color::srgb(0xb0e3f5);
    let mention_text = Color::srgb(0x033c52);
    Palette {
        is_dark: false,
        window: Color::srgb(0xb2d5f5),
        sidebar,
        content,
        pane_sidebar: sidebar,
        pane_content: content,
        row_sidebar: sidebar,
        row_content: content,
        pane_blur: 0.0,
        raised: Color::srgb(0xd4eafc),
        hairline,
        text: Color::srgb(0x061c33),
        text_muted: Color::srgb(0x1c405e),
        text_faint: Color::srgb(0x274d6e),
        accent,
        accent_text: Color::srgb(0xffffff),
        selection: accent.alpha(0.24),
        backdrop: Color::BLACK.alpha(0.32),
        skeleton: Color::srgb(0xb5d6f5),
        online: Color::srgb(0x095234),
        offline: Color::srgb(0x355775),
        warning: Color::srgb(0x693b00),
        danger: Color::srgb(0x9c1616),
        code_bg: Color::srgb(0xdbedfc),
        mention_bg,
        mention_text,
        syntax_keyword: Color::srgb(0x661ca3),
        syntax_string: Color::srgb(0x0f5732),
        syntax_comment: Color::srgb(0x33506e),
        syntax_number: Color::srgb(0x9c2e0a),
        syntax_function: Color::srgb(0x0a4594),
        syntax_type: Color::srgb(0x6b3d00),
        syntax_builtin: Color::srgb(0x045269),
        avatar_bg: [0x114f82, 0x40358a, 0x782954, 0x135c52, 0x753f1b, 0x18427a].map(Color::srgb),
        avatar_text: Color::srgb(0xffffff),
        active_row: Color::srgb(0xd9f0ff),
        active_edge: Some(accent),
        badge_bg: mention_bg,
        badge_text: mention_text,
        composer_border: hairline,
        has_prism_rim: true,
        atmosphere: [0x06b6d4, 0x2563eb, 0x0ea896].map(Color::srgb),
    }
}

fn ember_dark() -> Palette {
    let sidebar = Color::srgb(0x240710);
    let content = Color::srgb(0x330c18);
    let text = Color::srgb(0xfff0f3);
    let accent = Color::srgb(0xff6e7f);
    let hairline = Color::srgb(0x631c32);
    let mention_bg = Color::srgb(0x6e1a36);
    let mention_text = Color::srgb(0xffd6e2);
    Palette {
        is_dark: true,
        window: Color::srgb(0x17040a),
        sidebar,
        content,
        pane_sidebar: sidebar,
        pane_content: content,
        row_sidebar: sidebar,
        row_content: content,
        pane_blur: 0.0,
        raised: Color::srgb(0x4a1425),
        hairline,
        text,
        text_muted: Color::srgb(0xebbfd0),
        text_faint: Color::srgb(0xdfa8bd),
        accent,
        accent_text: Color::srgb(0x1a0408),
        selection: accent.alpha(0.34),
        backdrop: Color::BLACK.alpha(0.45),
        skeleton: Color::srgb(0x52182a),
        online: Color::srgb(0x6ef2aa),
        offline: Color::srgb(0xc48fa3),
        warning: Color::srgb(0xffcf5c),
        danger: Color::srgb(0xff99a8),
        code_bg: Color::srgb(0x1c050c),
        mention_bg,
        mention_text,
        syntax_keyword: Color::srgb(0xff99e6),
        syntax_string: Color::srgb(0xd1f58c),
        syntax_comment: Color::srgb(0xd19db0),
        syntax_number: Color::srgb(0xffb36b),
        syntax_function: Color::srgb(0x8cd1ff),
        syntax_type: Color::srgb(0xffe070),
        syntax_builtin: Color::srgb(0x7af0e6),
        avatar_bg: [0x852639, 0x7a244f, 0x453b87, 0x1f6148, 0x784417, 0x5c2b7a].map(Color::srgb),
        avatar_text: text,
        active_row: Color::srgb(0x57152b),
        active_edge: Some(accent),
        badge_bg: mention_bg,
        badge_text: mention_text,
        composer_border: hairline,
        has_prism_rim: true,
        atmosphere: [0xff6b7a, 0xff8c38, 0xb05cff].map(Color::srgb),
    }
}

fn ember_light() -> Palette {
    let sidebar = Color::srgb(0xfac7c2);
    let content = Color::srgb(0xfff1f0);
    let accent = Color::srgb(0x9e122e);
    let hairline = Color::srgb(0xe0aba4);
    let mention_bg = Color::srgb(0xf7bcc4);
    let mention_text = Color::srgb(0x630d20);
    Palette {
        is_dark: false,
        window: Color::srgb(0xf2b9b3),
        sidebar,
        content,
        pane_sidebar: sidebar,
        pane_content: content,
        row_sidebar: sidebar,
        row_content: content,
        pane_blur: 0.0,
        raised: Color::srgb(0xf5d4d0),
        hairline,
        text: Color::srgb(0x2b0a10),
        text_muted: Color::srgb(0x522129),
        text_faint: Color::srgb(0x5e2a33),
        accent,
        accent_text: Color::srgb(0xffffff),
        selection: accent.alpha(0.24),
        backdrop: Color::BLACK.alpha(0.32),
        skeleton: Color::srgb(0xe5b8b3),
        online: Color::srgb(0x0a502a),
        offline: Color::srgb(0x693740),
        warning: Color::srgb(0x693600),
        danger: Color::srgb(0x940f1c),
        code_bg: Color::srgb(0xf7dad7),
        mention_bg,
        mention_text,
        syntax_keyword: Color::srgb(0x701987),
        syntax_string: Color::srgb(0x135426),
        syntax_comment: Color::srgb(0x5c333b),
        syntax_number: Color::srgb(0x962705),
        syntax_function: Color::srgb(0x144199),
        syntax_type: Color::srgb(0x693900),
        syntax_builtin: Color::srgb(0x085063),
        avatar_bg: [0x822436, 0x7a1f4a, 0x3b3885, 0x1b5c42, 0x753f10, 0x572678].map(Color::srgb),
        avatar_text: Color::srgb(0xffffff),
        active_row: Color::srgb(0xffe0de),
        active_edge: Some(accent),
        badge_bg: mention_bg,
        badge_text: mention_text,
        composer_border: hairline,
        has_prism_rim: true,
        atmosphere: [0xf04824, 0xe01f66, 0x933be6].map(Color::srgb),
    }
}

fn iris_dark() -> Palette {
    let sidebar = Color::srgb(0x160a33);
    let content = Color::srgb(0x201047);
    let text = Color::srgb(0xf4edff);
    let accent = Color::srgb(0xc982ff);
    let hairline = Color::srgb(0x43278a);
    let mention_bg = Color::srgb(0x4d1f85);
    let mention_text = Color::srgb(0xf2d9ff);
    Palette {
        is_dark: true,
        window: Color::srgb(0x0c051f),
        sidebar,
        content,
        pane_sidebar: sidebar,
        pane_content: content,
        row_sidebar: sidebar,
        row_content: content,
        pane_blur: 0.0,
        raised: Color::srgb(0x301a66),
        hairline,
        text,
        text_muted: Color::srgb(0xcfbff5),
        text_faint: Color::srgb(0xbea9eb),
        accent,
        accent_text: Color::srgb(0x110524),
        selection: accent.alpha(0.34),
        backdrop: Color::BLACK.alpha(0.45),
        skeleton: Color::srgb(0x371f73),
        online: Color::srgb(0x57f7c2),
        offline: Color::srgb(0xa38fd1),
        warning: Color::srgb(0xffd266),
        danger: Color::srgb(0xff82ae),
        code_bg: Color::srgb(0x110729),
        mention_bg,
        mention_text,
        syntax_keyword: Color::srgb(0xff85d8),
        syntax_string: Color::srgb(0x8ff7c5),
        syntax_comment: Color::srgb(0xb09de0),
        syntax_number: Color::srgb(0xffa685),
        syntax_function: Color::srgb(0x70d6ff),
        syntax_type: Color::srgb(0xffe075),
        syntax_builtin: Color::srgb(0x63f5ff),
        avatar_bg: [0x592ea3, 0x7d266b, 0x1d5485, 0x1a6354, 0x784021, 0x423896].map(Color::srgb),
        avatar_text: text,
        active_row: Color::srgb(0x3d1e7d),
        active_edge: Some(accent),
        badge_bg: mention_bg,
        badge_text: mention_text,
        composer_border: hairline,
        has_prism_rim: true,
        atmosphere: [0xc475ff, 0xff3eb5, 0x29f5e8].map(Color::srgb),
    }
}

fn iris_light() -> Palette {
    let sidebar = Color::srgb(0xdecdfa);
    let content = Color::srgb(0xf6f2ff);
    let accent = Color::srgb(0x7b1cb8);
    let hairline = Color::srgb(0xc6b3f0);
    let mention_bg = Color::srgb(0xe2c7ff);
    let mention_text = Color::srgb(0x4c0d7a);
    Palette {
        is_dark: false,
        window: Color::srgb(0xcfc0f5),
        sidebar,
        content,
        pane_sidebar: sidebar,
        pane_content: content,
        row_sidebar: sidebar,
        row_content: content,
        pane_blur: 0.0,
        raised: Color::srgb(0xe6dafc),
        hairline,
        text: Color::srgb(0x170836),
        text_muted: Color::srgb(0x3a2466),
        text_faint: Color::srgb(0x472f75),
        accent,
        accent_text: Color::srgb(0xffffff),
        selection: accent.alpha(0.24),
        backdrop: Color::BLACK.alpha(0.32),
        skeleton: Color::srgb(0xcfbef2),
        online: Color::srgb(0x074a2f),
        offline: Color::srgb(0x523c7d),
        warning: Color::srgb(0x663800),
        danger: Color::srgb(0x8c0e2e),
        code_bg: Color::srgb(0xeae2fa),
        mention_bg,
        mention_text,
        syntax_keyword: Color::srgb(0x8c1275),
        syntax_string: Color::srgb(0x0f5732),
        syntax_comment: Color::srgb(0x4a3873),
        syntax_number: Color::srgb(0x9c2e0a),
        syntax_function: Color::srgb(0x1241a3),
        syntax_type: Color::srgb(0x6b3d00),
        syntax_builtin: Color::srgb(0x06526b),
        avatar_bg: [0x54269e, 0x7a1f66, 0x184e82, 0x155c4d, 0x753c1a, 0x3b3191].map(Color::srgb),
        avatar_text: Color::srgb(0xffffff),
        active_row: Color::srgb(0xede0ff),
        active_edge: Some(accent),
        badge_bg: mention_bg,
        badge_text: mention_text,
        composer_border: hairline,
        has_prism_rim: true,
        atmosphere: [0x8b46f7, 0xe833a8, 0x06b6d4].map(Color::srgb),
    }
}

/// Width of the sidebar until the user drags its edge.
pub(crate) const SIDEBAR_WIDTH: f32 = 252.0;
/// The most of the window's width the sidebar takes, however wide the user made it.
pub(crate) const SIDEBAR_MAX_FRACTION: f32 = 0.45;
/// The narrowest and widest the user can make the sidebar and the Inbox's list. At 180 points the
/// sidebar's header still has room for its three buttons and the start of the Organization's name.
pub use zmodel::{
    COMPACT_TOPIC_NAME_DEFAULT, COMPACT_TOPIC_NAME_MAX_WIDTH, COMPACT_TOPIC_NAME_MIN_WIDTH,
    PANE_MAX_WIDTH, PANE_MIN_WIDTH,
};
/// Room reserved for padding, gaps, preview, timestamp, and unread badge beside the compact Topic
/// name column.
pub(crate) const COMPACT_BODY_MIN_WIDTH: f32 = 200.0;
/// Horizontal padding and column gap of a row in the compact Channel view.
pub(crate) const COMPACT_ROW_PAD: f32 = 20.0;
pub(crate) const COMPACT_ROW_GAP: f32 = 12.0;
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

/// Typography for sidebar section headings (Channels, People / Direct Messages).
pub(crate) fn sidebar_section_style(size_pt: u16) -> TextStyle {
    TextStyle::new(f32::from(size_pt), 700.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contrast(a: Color, b: Color) -> f32 {
        let (la, lb) = (a.luminance() + 0.05, b.luminance() + 0.05);
        la.max(lb) / la.min(lb)
    }

    #[test]
    fn palette_text_meets_wcag_aa() {
        let mut failing: Vec<String> = Vec::new();
        for preset in ThemePreset::ALL {
            for dark_mode in [true, false] {
                let p = palette(preset, dark_mode);
                let mode_name = if dark_mode { "dark" } else { "light" };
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
                pairs.push(("text", p.text, "active_row", p.active_row));
                pairs.push(("text_muted", p.text_muted, "active_row", p.active_row));
                pairs.push(("badge_text", p.badge_text, "badge_bg", p.badge_bg));
                for bg in p.avatar_bg {
                    pairs.push(("avatar_text", p.avatar_text, "avatar", bg));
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
                for (f, fg, b, bg) in pairs {
                    let ratio = contrast(fg, bg);
                    if ratio < 4.5 {
                        failing.push(format!("{preset:?}/{mode_name}: {f} on {b}: {ratio:.2}:1"));
                    }
                }
            }
        }
        assert!(failing.is_empty(), "below 4.5:1: {failing:#?}");
    }

    #[test]
    fn palette_with_background_meets_wcag_aa() {
        let mut failing: Vec<String> = Vec::new();
        for preset in ThemePreset::ALL {
            for dark_mode in [true, false] {
                let worst_under = if dark_mode {
                    Color::WHITE
                } else {
                    Color::BLACK
                };
                let mode_name = if dark_mode { "dark" } else { "light" };
                for strength in [BackgroundStrength::Subtle, BackgroundStrength::Balanced] {
                    let p = palette(preset, dark_mode).with_background(
                        BackgroundStyle::Custom,
                        strength,
                        true,
                    );
                    for (bg_name, pane) in [
                        ("pane_sidebar", p.pane_sidebar),
                        ("pane_content", p.pane_content),
                    ] {
                        let effective = composite_over(pane, worst_under);
                        for (fg_name, fg) in [
                            ("text", p.text),
                            ("text_muted", p.text_muted),
                            ("text_faint", p.text_faint),
                            ("accent", p.accent),
                            ("danger", p.danger),
                            ("warning", p.warning),
                            ("online", p.online),
                        ] {
                            let ratio = contrast(fg, effective);
                            if ratio < 4.5 {
                                failing.push(format!(
                                    "{preset:?}/{mode_name}/{strength:?}: {fg_name} on {bg_name}: {ratio:.2}:1"
                                ));
                            }
                        }
                    }
                }
                // Vivid keeps primary body text >= 4.5:1 even over worst-case white/black.
                let vivid = palette(preset, dark_mode).with_background(
                    BackgroundStyle::Custom,
                    BackgroundStrength::Vivid,
                    true,
                );
                for (bg_name, pane) in [
                    ("pane_sidebar", vivid.pane_sidebar),
                    ("pane_content", vivid.pane_content),
                ] {
                    let effective = composite_over(pane, worst_under);
                    let ratio = contrast(vivid.text, effective);
                    if ratio < 4.5 {
                        failing.push(format!(
                            "{preset:?}/{mode_name}/Vivid: text on {bg_name}: {ratio:.2}:1"
                        ));
                    }
                }
            }
        }
        assert!(
            failing.is_empty(),
            "below 4.5:1 over worst-case bg: {failing:#?}"
        );
    }

    fn to_srgb(v: f32) -> f32 {
        let v = v.clamp(0.0, 1.0);
        if v <= 0.003_130_8 {
            v * 12.92
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        }
    }

    fn srgb_distance(a: Color, b: Color) -> f32 {
        let dr = to_srgb(a.r) - to_srgb(b.r);
        let dg = to_srgb(a.g) - to_srgb(b.g);
        let db = to_srgb(a.b) - to_srgb(b.b);
        (dr * dr + dg * dg + db * db).sqrt()
    }

    #[test]
    fn presets_are_visually_distinct() {
        let mut too_close: Vec<String> = Vec::new();
        for dark_mode in [true, false] {
            let mode_name = if dark_mode { "dark" } else { "light" };
            let palettes: Vec<(ThemePreset, Palette)> = ThemePreset::ALL
                .into_iter()
                .map(|preset| (preset, palette(preset, dark_mode)))
                .collect();
            for (i, (a_preset, a)) in palettes.iter().enumerate() {
                for (b_preset, b) in &palettes[i + 1..] {
                    let sidebar_d = srgb_distance(a.sidebar, b.sidebar);
                    let content_d = srgb_distance(a.content, b.content);
                    let accent_d = srgb_distance(a.accent, b.accent);
                    // Require meaningful perceptual sRGB separation in both surfaces and accents
                    // so themes never collapse into subtle greyscale tints of each other.
                    let surface_min = if dark_mode { 0.07 } else { 0.09 };
                    if sidebar_d.max(content_d) < surface_min {
                        too_close.push(format!(
                            "{a_preset:?} vs {b_preset:?} ({mode_name}) surfaces too close: sidebar={sidebar_d:.3}, content={content_d:.3}"
                        ));
                    }
                    if accent_d < 0.25 {
                        too_close.push(format!(
                            "{a_preset:?} vs {b_preset:?} ({mode_name}) accents too close: accent={accent_d:.3}"
                        ));
                    }
                }
            }
        }
        assert!(too_close.is_empty(), "themes too similar: {too_close:#?}");
    }

    #[test]
    fn palette_over_procedural_mesh_meets_wcag_aa() {
        let mut failing: Vec<String> = Vec::new();
        for preset in ThemePreset::ALL {
            for dark_mode in [true, false] {
                let mode_name = if dark_mode { "dark" } else { "light" };
                let solid = palette(preset, dark_mode);
                let (_, _, rgba) = crate::background::test_mesh_rgba(preset, &solid);
                // Find the extreme background pixel against text polarity: brightest pixel in dark
                // mode, darkest pixel in light mode.
                let mut worst = solid.window;
                for px in rgba.as_chunks::<4>().0 {
                    let c = Color::srgb(
                        (u32::from(px[0]) << 16) | (u32::from(px[1]) << 8) | u32::from(px[2]),
                    );
                    if (dark_mode && c.luminance() > worst.luminance())
                        || (!dark_mode && c.luminance() < worst.luminance())
                    {
                        worst = c;
                    }
                }
                for strength in [BackgroundStrength::Subtle, BackgroundStrength::Balanced] {
                    let p = solid.with_background(BackgroundStyle::Mesh, strength, false);
                    for (bg_name, pane) in [
                        ("pane_sidebar", p.pane_sidebar),
                        ("pane_content", p.pane_content),
                    ] {
                        let effective = composite_over(pane, worst);
                        for (fg_name, fg) in [
                            ("text", p.text),
                            ("text_muted", p.text_muted),
                            ("text_faint", p.text_faint),
                            ("accent", p.accent),
                            ("danger", p.danger),
                            ("warning", p.warning),
                            ("online", p.online),
                        ] {
                            let ratio = contrast(fg, effective);
                            if ratio < 4.5 {
                                failing.push(format!(
                                    "{preset:?}/{mode_name}/{strength:?}: {fg_name} on {bg_name} over Mesh peak: {ratio:.2}:1"
                                ));
                            }
                        }
                    }
                }
                let vivid =
                    solid.with_background(BackgroundStyle::Mesh, BackgroundStrength::Vivid, false);
                for (bg_name, pane) in [
                    ("pane_sidebar", vivid.pane_sidebar),
                    ("pane_content", vivid.pane_content),
                ] {
                    let effective = composite_over(pane, worst);
                    let ratio = contrast(vivid.text, effective);
                    if ratio < 4.5 {
                        failing.push(format!(
                            "{preset:?}/{mode_name}/Vivid: text on {bg_name} over Mesh peak: {ratio:.2}:1"
                        ));
                    }
                }
            }
        }
        assert!(
            failing.is_empty(),
            "below 4.5:1 over procedural Mesh peak: {failing:#?}"
        );
    }

    #[test]
    fn legible_channel_color_meets_wcag_aa_across_all_presets() {
        let mut failing: Vec<String> = Vec::new();
        let samples = crate::channel_list::CHANNEL_COLOR_PALETTE
            .iter()
            .copied()
            .chain(["#000000", "#ffffff", "#222222", "#eeeeee"]);
        let check_palette =
            |label: &str, p: &Palette, worst_under: Color, failing: &mut Vec<String>| {
                let pane_bg = if p.pane_sidebar.a < 1.0 {
                    Some(("pane_sidebar", composite_over(p.pane_sidebar, worst_under)))
                } else {
                    None
                };
                for hex in samples.clone() {
                    let Some(raw) = crate::view::parse_hex_color(hex) else {
                        failing.push(format!("unparseable hex {hex}"));
                        continue;
                    };
                    let adjusted = legible_channel_color(raw, p);
                    for (surface_name, bg) in [
                        ("sidebar", p.sidebar),
                        ("raised", p.raised),
                        ("active_row", p.active_row),
                    ]
                    .into_iter()
                    .chain(pane_bg)
                    {
                        let ratio = contrast(adjusted, bg);
                        if ratio < 4.49 {
                            failing.push(format!("{label} {hex} on {surface_name}: {ratio:.2}:1"));
                        }
                    }
                }
            };
        for preset in ThemePreset::ALL {
            for dark_mode in [true, false] {
                let solid = palette(preset, dark_mode);
                let worst_custom = if dark_mode {
                    Color::WHITE
                } else {
                    Color::BLACK
                };
                check_palette(
                    &format!("{preset:?} dark={dark_mode} solid"),
                    &solid,
                    worst_custom,
                    &mut failing,
                );
                let (_, _, rgba) = crate::background::test_mesh_rgba(preset, &solid);
                let mut worst_mesh = solid.window;
                for px in rgba.as_chunks::<4>().0 {
                    let c = Color::srgb(
                        (u32::from(px[0]) << 16) | (u32::from(px[1]) << 8) | u32::from(px[2]),
                    );
                    if (dark_mode && c.luminance() > worst_mesh.luminance())
                        || (!dark_mode && c.luminance() < worst_mesh.luminance())
                    {
                        worst_mesh = c;
                    }
                }
                for (bg_style, has_custom, worst_under) in [
                    (BackgroundStyle::Custom, true, worst_custom),
                    (BackgroundStyle::Mesh, false, worst_mesh),
                ] {
                    for strength in [BackgroundStrength::Subtle, BackgroundStrength::Balanced] {
                        let p = solid.with_background(bg_style, strength, has_custom);
                        check_palette(
                            &format!("{preset:?} dark={dark_mode} {bg_style:?}/{strength:?}"),
                            &p,
                            worst_under,
                            &mut failing,
                        );
                    }
                }
            }
        }
        assert!(
            failing.is_empty(),
            "low contrast channel colors: {failing:#?}"
        );
    }

    /// The pixel of the procedural Mesh of `preset` that is worst for text.
    fn worst_mesh_pixel(preset: ThemePreset, solid: &Palette) -> Color {
        let (_, _, rgba) = crate::background::test_mesh_rgba(preset, solid);
        let mut worst = solid.window;
        for px in rgba.as_chunks::<4>().0 {
            let c =
                Color::srgb((u32::from(px[0]) << 16) | (u32::from(px[1]) << 8) | u32::from(px[2]));
            if (c.luminance() > worst.luminance()) == solid.is_dark {
                worst = c;
            }
        }
        worst
    }

    /// Each palette with the opaque colors its sidebar can have: solid, and `Subtle` and
    /// `Balanced` over the worst of a custom image and of the Mesh.
    fn sidebars() -> Vec<(String, Palette, Vec<Color>)> {
        let mut out = Vec::new();
        for preset in ThemePreset::ALL {
            for dark_mode in [true, false] {
                let solid = palette(preset, dark_mode);
                let name = format!("{preset:?} dark={dark_mode}");
                out.push((format!("{name} solid"), solid, vec![solid.sidebar]));
                let worst_image = if dark_mode {
                    Color::WHITE
                } else {
                    Color::BLACK
                };
                for (style, under) in [
                    (BackgroundStyle::Custom, worst_image),
                    (BackgroundStyle::Mesh, worst_mesh_pixel(preset, &solid)),
                ] {
                    for strength in [BackgroundStrength::Subtle, BackgroundStrength::Balanced] {
                        let p = solid.with_background(style, strength, true);
                        let panes = vec![p.sidebar, composite_over(p.pane_sidebar, under)];
                        out.push((format!("{name} {style:?}/{strength:?}"), p, panes));
                    }
                }
            }
        }
        out
    }

    fn card_colors() -> Vec<Option<Color>> {
        crate::channel_list::CHANNEL_COLOR_PALETTE
            .iter()
            .copied()
            .chain(["#000000", "#ffffff", "#222222", "#eeeeee", "#ff0000"])
            .map(crate::view::parse_hex_color)
            .chain([None])
            .collect()
    }

    #[test]
    fn channel_card_text_meets_wcag_aa_across_all_presets() {
        let mut failing: Vec<String> = Vec::new();
        for (name, p, panes) in sidebars() {
            for color in card_colors() {
                for muted in [false, true] {
                    let card = ChannelCard::new(color, muted, &p);
                    for (part, rows) in [
                        (CardPart::Header, &card.header),
                        (CardPart::Topics, &card.topics),
                    ] {
                        let states = ["rest", "hover", "active"];
                        for (state, bg) in panes
                            .iter()
                            .flat_map(|&pane| states.into_iter().zip(card.rows_over(part, pane)))
                        {
                            for (ink_name, ink) in [
                                ("text", rows.text),
                                ("text_muted", rows.text_muted),
                                ("text_faint", rows.text_faint),
                                ("warning", rows.warning),
                            ] {
                                let ratio = contrast(ink, bg);
                                if ratio < 4.49 {
                                    failing.push(format!(
                                        "{name} {color:?} muted={muted} {part:?} {state}: {ink_name} {ratio:.2}:1"
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }
        assert!(
            failing.is_empty(),
            "{} below 4.5:1: {:#?}",
            failing.len(),
            &failing[..failing.len().min(20)]
        );
    }

    #[test]
    fn channel_card_rows_stay_apart() {
        for (name, p, _) in sidebars() {
            for color in card_colors() {
                let card = ChannelCard::new(color, false, &p);
                let muted = ChannelCard::new(color, true, &p);
                let what = format!("{name} {color:?}");
                assert!(card.fill.a > 0.0, "{what}: the Topics have a tint");
                assert!(
                    card.header.row_sidebar.a > card.fill.a * 1.5,
                    "{what}: {} over {}",
                    card.header.row_sidebar.a,
                    card.fill.a
                );
                assert!(muted.fill.a < card.fill.a, "{what}: muted");
                assert!(
                    muted.header.row_sidebar.a < card.header.row_sidebar.a,
                    "{what}: muted"
                );
                for (part, rows) in [
                    (CardPart::Header, &card.header),
                    (CardPart::Topics, &card.topics),
                ] {
                    let [rest, hover, _] = card.rows_over(part, p.sidebar);
                    let moved = srgb_distance(rest, hover);
                    assert!(moved > 0.03, "{what} {part:?}: hover moves {moved:.3}");
                    assert!(rows.active_edge.is_some(), "{what}: the active row's edge");
                    assert_eq!(rows.active_row.a, 1.0, "{what}");
                }
            }
        }
    }

    #[test]
    fn the_worst_pane_is_at_least_as_bad_as_the_mesh() {
        for preset in ThemePreset::ALL {
            for dark_mode in [true, false] {
                let solid = palette(preset, dark_mode);
                let p =
                    solid.with_background(BackgroundStyle::Mesh, BackgroundStrength::Vivid, false);
                let drawn = composite_over(p.pane_sidebar, worst_mesh_pixel(preset, &solid));
                let assumed = worst_sidebar_pane(&p).unwrap_or(p.sidebar);
                let (drawn, assumed) = (drawn.luminance(), assumed.luminance());
                assert!(
                    if dark_mode {
                        assumed >= drawn
                    } else {
                        assumed <= drawn
                    },
                    "{preset:?} dark={dark_mode}: {assumed} for {drawn}"
                );
            }
        }
    }
}
