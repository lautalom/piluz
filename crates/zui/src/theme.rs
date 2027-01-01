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
        let (sidebar_alpha, content_alpha, blur, boost) = match (style, strength, self.is_dark) {
            (BackgroundStyle::Custom, BackgroundStrength::Subtle, true) => (0.97, 0.965, 8.0, 0.35),
            (BackgroundStyle::Custom, BackgroundStrength::Balanced, true) => {
                (0.955, 0.95, 6.0, 0.50)
            }
            (BackgroundStyle::Custom, BackgroundStrength::Vivid, true) => (0.90, 0.88, 4.0, 0.55),
            (BackgroundStyle::Custom, BackgroundStrength::Subtle, false) => (0.93, 0.91, 8.0, 0.25),
            (BackgroundStyle::Custom, BackgroundStrength::Balanced, false) => {
                (0.88, 0.85, 6.0, 0.38)
            }
            (BackgroundStyle::Custom, BackgroundStrength::Vivid, false) => (0.80, 0.76, 4.0, 0.45),
            (_, BackgroundStrength::Subtle, _) => (0.90, 0.86, 0.0, 0.0),
            (_, BackgroundStrength::Balanced, _) => (0.82, 0.76, 0.0, 0.0),
            (_, BackgroundStrength::Vivid, _) => (0.72, 0.64, 0.0, 0.0),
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

    /// Swatch preview colors `(sidebar, content, accent)` for the theme picker.
    pub(crate) fn swatch(preset: ThemePreset, is_dark: bool) -> (Color, Color, Color) {
        let p = palette(preset, is_dark);
        (p.sidebar, p.content, p.accent)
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
    }
}

fn paper_dark() -> Palette {
    let sidebar = Color::srgb(0x1b1815);
    let content = Color::srgb(0x211e1a);
    let text = Color::srgb(0xede7de);
    let accent = Color::srgb(0xdba05c);
    Palette {
        is_dark: true,
        window: Color::srgb(0x151210),
        sidebar,
        content,
        pane_sidebar: sidebar,
        pane_content: content,
        row_sidebar: sidebar,
        row_content: content,
        pane_blur: 0.0,
        raised: Color::srgb(0x2b2621),
        hairline: Color::srgb(0x363029),
        text,
        text_muted: Color::srgb(0xb8afa3),
        text_faint: Color::srgb(0xa3998c),
        accent,
        accent_text: Color::srgb(0x14100b),
        selection: accent.alpha(0.28),
        backdrop: Color::BLACK.alpha(0.4),
        skeleton: Color::srgb(0x2e2923),
        online: Color::srgb(0x5dc98d),
        offline: Color::srgb(0x8c8378),
        warning: Color::srgb(0xe8b254),
        danger: Color::srgb(0xf0786c),
        code_bg: Color::srgb(0x181512),
        mention_bg: Color::srgb(0x473624),
        mention_text: Color::srgb(0xf7dbb8),
        syntax_keyword: Color::srgb(0xd49be8),
        syntax_string: Color::srgb(0xbce08b),
        syntax_comment: Color::srgb(0xa19788),
        syntax_number: Color::srgb(0xf29674),
        syntax_function: Color::srgb(0x8ab4f8),
        syntax_type: Color::srgb(0xf5c969),
        syntax_builtin: Color::srgb(0x7dd4d8),
        avatar_bg: [0x544482, 0x7d3d56, 0x33664c, 0x7d4c26, 0x2c5c73, 0x6b4738].map(Color::srgb),
        avatar_text: text,
    }
}

fn paper_light() -> Palette {
    let sidebar = Color::srgb(0xf4efe6);
    let content = Color::srgb(0xfbf8f2);
    let accent = Color::srgb(0x964b13);
    Palette {
        is_dark: false,
        window: Color::srgb(0xe9e2d6),
        sidebar,
        content,
        pane_sidebar: sidebar,
        pane_content: content,
        row_sidebar: sidebar,
        row_content: content,
        pane_blur: 0.0,
        raised: Color::srgb(0xebe4d8),
        hairline: Color::srgb(0xd8cfc0),
        text: Color::srgb(0x1f1b16),
        text_muted: Color::srgb(0x4a4339),
        text_faint: Color::srgb(0x574f44),
        accent,
        accent_text: Color::srgb(0xffffff),
        selection: accent.alpha(0.20),
        backdrop: Color::BLACK.alpha(0.30),
        skeleton: Color::srgb(0xe0d8ca),
        online: Color::srgb(0x17663e),
        offline: Color::srgb(0x696054),
        warning: Color::srgb(0x7d4b00),
        danger: Color::srgb(0xb5261e),
        code_bg: Color::srgb(0xf2ece1),
        mention_bg: Color::srgb(0xf5dec6),
        mention_text: Color::srgb(0x6e3208),
        syntax_keyword: Color::srgb(0x78289e),
        syntax_string: Color::srgb(0x216634),
        syntax_comment: Color::srgb(0x5c5449),
        syntax_number: Color::srgb(0xa33a0f),
        syntax_function: Color::srgb(0x1d4ea8),
        syntax_type: Color::srgb(0x7c4a00),
        syntax_builtin: Color::srgb(0x0d6173),
        avatar_bg: [0x473d82, 0x7d3252, 0x266346, 0x7d461d, 0x215973, 0x693f2b].map(Color::srgb),
        avatar_text: Color::srgb(0xffffff),
    }
}

fn grove_dark() -> Palette {
    let sidebar = Color::srgb(0x131c18);
    let content = Color::srgb(0x18231e);
    let text = Color::srgb(0xe4efe9);
    let accent = Color::srgb(0x52c78d);
    Palette {
        is_dark: true,
        window: Color::srgb(0x0e1512),
        sidebar,
        content,
        pane_sidebar: sidebar,
        pane_content: content,
        row_sidebar: sidebar,
        row_content: content,
        pane_blur: 0.0,
        raised: Color::srgb(0x212f29),
        hairline: Color::srgb(0x2b3b34),
        text,
        text_muted: Color::srgb(0xa4bab0),
        text_faint: Color::srgb(0x90a89d),
        accent,
        accent_text: Color::srgb(0x09140e),
        selection: accent.alpha(0.26),
        backdrop: Color::BLACK.alpha(0.4),
        skeleton: Color::srgb(0x24332c),
        online: Color::srgb(0x57d195),
        offline: Color::srgb(0x7b9187),
        warning: Color::srgb(0xe3b154),
        danger: Color::srgb(0xf07870),
        code_bg: Color::srgb(0x111915),
        mention_bg: Color::srgb(0x1f4232),
        mention_text: Color::srgb(0xbaf2d4),
        syntax_keyword: Color::srgb(0xcfa0ee),
        syntax_string: Color::srgb(0xbce892),
        syntax_comment: Color::srgb(0x8aa397),
        syntax_number: Color::srgb(0xf59573),
        syntax_function: Color::srgb(0x7db3ff),
        syntax_type: Color::srgb(0xf7cc6d),
        syntax_builtin: Color::srgb(0x7ae0d9),
        avatar_bg: [0x2c5e4d, 0x3b4d87, 0x733b5b, 0x734b28, 0x265e73, 0x56438a].map(Color::srgb),
        avatar_text: text,
    }
}

fn grove_light() -> Palette {
    let sidebar = Color::srgb(0xeef5f0);
    let content = Color::srgb(0xf8fbf9);
    let accent = Color::srgb(0x196b45);
    Palette {
        is_dark: false,
        window: Color::srgb(0xe2ece5),
        sidebar,
        content,
        pane_sidebar: sidebar,
        pane_content: content,
        row_sidebar: sidebar,
        row_content: content,
        pane_blur: 0.0,
        raised: Color::srgb(0xe4eee7),
        hairline: Color::srgb(0xcddcd2),
        text: Color::srgb(0x132019),
        text_muted: Color::srgb(0x3a4e43),
        text_faint: Color::srgb(0x465c50),
        accent,
        accent_text: Color::srgb(0xffffff),
        selection: accent.alpha(0.20),
        backdrop: Color::BLACK.alpha(0.30),
        skeleton: Color::srgb(0xd7e4db),
        online: Color::srgb(0x14663c),
        offline: Color::srgb(0x556b5f),
        warning: Color::srgb(0x7c4b00),
        danger: Color::srgb(0xb52420),
        code_bg: Color::srgb(0xecf3ee),
        mention_bg: Color::srgb(0xcfead9),
        mention_text: Color::srgb(0x104d2f),
        syntax_keyword: Color::srgb(0x7728a3),
        syntax_string: Color::srgb(0x1a6634),
        syntax_comment: Color::srgb(0x4c6155),
        syntax_number: Color::srgb(0xa33a0f),
        syntax_function: Color::srgb(0x1b4eb3),
        syntax_type: Color::srgb(0x7a4a00),
        syntax_builtin: Color::srgb(0x0b6175),
        avatar_bg: [0x216147, 0x33478c, 0x7a325c, 0x784621, 0x1f5b78, 0x543d8a].map(Color::srgb),
        avatar_text: Color::srgb(0xffffff),
    }
}

fn ocean_dark() -> Palette {
    let sidebar = Color::srgb(0x121a24);
    let content = Color::srgb(0x17212e);
    let text = Color::srgb(0xe5edf7);
    let accent = Color::srgb(0x5bb2fa);
    Palette {
        is_dark: true,
        window: Color::srgb(0x0d131b),
        sidebar,
        content,
        pane_sidebar: sidebar,
        pane_content: content,
        row_sidebar: sidebar,
        row_content: content,
        pane_blur: 0.0,
        raised: Color::srgb(0x202d3d),
        hairline: Color::srgb(0x2a394d),
        text,
        text_muted: Color::srgb(0xa3b5cc),
        text_faint: Color::srgb(0x8fa4bf),
        accent,
        accent_text: Color::srgb(0x09111a),
        selection: accent.alpha(0.28),
        backdrop: Color::BLACK.alpha(0.4),
        skeleton: Color::srgb(0x233142),
        online: Color::srgb(0x52cc92),
        offline: Color::srgb(0x7c8fa6),
        warning: Color::srgb(0xe5b155),
        danger: Color::srgb(0xf27872),
        code_bg: Color::srgb(0x101721),
        mention_bg: Color::srgb(0x1f3a5c),
        mention_text: Color::srgb(0xc2e2ff),
        syntax_keyword: Color::srgb(0xcf9df0),
        syntax_string: Color::srgb(0xbee894),
        syntax_comment: Color::srgb(0x89a0bf),
        syntax_number: Color::srgb(0xf79674),
        syntax_function: Color::srgb(0x7dbaff),
        syntax_type: Color::srgb(0xfacb6e),
        syntax_builtin: Color::srgb(0x7fe3f2),
        avatar_bg: [0x265980, 0x3b4a8c, 0x783a5c, 0x2a6650, 0x784a2a, 0x56438f].map(Color::srgb),
        avatar_text: text,
    }
}

fn ocean_light() -> Palette {
    let sidebar = Color::srgb(0xeef4fa);
    let content = Color::srgb(0xf8fbfe);
    let accent = Color::srgb(0x145ea8);
    Palette {
        is_dark: false,
        window: Color::srgb(0xe1ebf5),
        sidebar,
        content,
        pane_sidebar: sidebar,
        pane_content: content,
        row_sidebar: sidebar,
        row_content: content,
        pane_blur: 0.0,
        raised: Color::srgb(0xe3edf7),
        hairline: Color::srgb(0xcad9e8),
        text: Color::srgb(0x121e2b),
        text_muted: Color::srgb(0x3a4c5e),
        text_faint: Color::srgb(0x475a6e),
        accent,
        accent_text: Color::srgb(0xffffff),
        selection: accent.alpha(0.20),
        backdrop: Color::BLACK.alpha(0.30),
        skeleton: Color::srgb(0xd6e3f0),
        online: Color::srgb(0x14663e),
        offline: Color::srgb(0x55687a),
        warning: Color::srgb(0x7c4b00),
        danger: Color::srgb(0xb52420),
        code_bg: Color::srgb(0xebf2f8),
        mention_bg: Color::srgb(0xd1e6fa),
        mention_text: Color::srgb(0x0f4278),
        syntax_keyword: Color::srgb(0x7728a3),
        syntax_string: Color::srgb(0x1a6634),
        syntax_comment: Color::srgb(0x4b5e73),
        syntax_number: Color::srgb(0xa33a0f),
        syntax_function: Color::srgb(0x164ea8),
        syntax_type: Color::srgb(0x7a4a00),
        syntax_builtin: Color::srgb(0x096078),
        avatar_bg: [0x1f567d, 0x33478c, 0x7a325c, 0x24634b, 0x784621, 0x543d8a].map(Color::srgb),
        avatar_text: Color::srgb(0xffffff),
    }
}

fn ember_dark() -> Palette {
    let sidebar = Color::srgb(0x1d1614);
    let content = Color::srgb(0x241c19);
    let text = Color::srgb(0xf2e8e4);
    let accent = Color::srgb(0xf28b5e);
    Palette {
        is_dark: true,
        window: Color::srgb(0x16100f),
        sidebar,
        content,
        pane_sidebar: sidebar,
        pane_content: content,
        row_sidebar: sidebar,
        row_content: content,
        pane_blur: 0.0,
        raised: Color::srgb(0x2f2521),
        hairline: Color::srgb(0x3b2f2a),
        text,
        text_muted: Color::srgb(0xc2ada4),
        text_faint: Color::srgb(0xad978e),
        accent,
        accent_text: Color::srgb(0x170d09),
        selection: accent.alpha(0.28),
        backdrop: Color::BLACK.alpha(0.4),
        skeleton: Color::srgb(0x332824),
        online: Color::srgb(0x5ec98f),
        offline: Color::srgb(0x947f77),
        warning: Color::srgb(0xebb557),
        danger: Color::srgb(0xf57c76),
        code_bg: Color::srgb(0x1a1311),
        mention_bg: Color::srgb(0x4f2e22),
        mention_text: Color::srgb(0xffd7c7),
        syntax_keyword: Color::srgb(0xd99eeb),
        syntax_string: Color::srgb(0xc2e38f),
        syntax_comment: Color::srgb(0xa89288),
        syntax_number: Color::srgb(0xf79974),
        syntax_function: Color::srgb(0x8cb8ff),
        syntax_type: Color::srgb(0xf7cc6d),
        syntax_builtin: Color::srgb(0x82dce0),
        avatar_bg: [0x7a4228, 0x7a3856, 0x3b4a87, 0x2f634c, 0x2b5c75, 0x5c428a].map(Color::srgb),
        avatar_text: text,
    }
}

fn ember_light() -> Palette {
    let sidebar = Color::srgb(0xf7f0eb);
    let content = Color::srgb(0xfdf9f6);
    let accent = Color::srgb(0xad3e18);
    Palette {
        is_dark: false,
        window: Color::srgb(0xeee3dc),
        sidebar,
        content,
        pane_sidebar: sidebar,
        pane_content: content,
        row_sidebar: sidebar,
        row_content: content,
        pane_blur: 0.0,
        raised: Color::srgb(0xefe4dc),
        hairline: Color::srgb(0xddcdc3),
        text: Color::srgb(0x231713),
        text_muted: Color::srgb(0x523f38),
        text_faint: Color::srgb(0x5e4a42),
        accent,
        accent_text: Color::srgb(0xffffff),
        selection: accent.alpha(0.20),
        backdrop: Color::BLACK.alpha(0.30),
        skeleton: Color::srgb(0xe5d7ce),
        online: Color::srgb(0x16663d),
        offline: Color::srgb(0x705a52),
        warning: Color::srgb(0x7c4900),
        danger: Color::srgb(0xb3221c),
        code_bg: Color::srgb(0xf5ece6),
        mention_bg: Color::srgb(0xf7d9cc),
        mention_text: Color::srgb(0x78250a),
        syntax_keyword: Color::srgb(0x78269e),
        syntax_string: Color::srgb(0x1f6633),
        syntax_comment: Color::srgb(0x634f47),
        syntax_number: Color::srgb(0xa3360d),
        syntax_function: Color::srgb(0x1d4ea8),
        syntax_type: Color::srgb(0x7a4800),
        syntax_builtin: Color::srgb(0x0c6173),
        avatar_bg: [0x7d3c20, 0x7a3254, 0x33478c, 0x24634b, 0x1f5978, 0x563d8a].map(Color::srgb),
        avatar_text: Color::srgb(0xffffff),
    }
}

fn iris_dark() -> Palette {
    let sidebar = Color::srgb(0x171521);
    let content = Color::srgb(0x1e1b2b);
    let text = Color::srgb(0xebe8f5);
    let accent = Color::srgb(0xa38cff);
    Palette {
        is_dark: true,
        window: Color::srgb(0x11101a),
        sidebar,
        content,
        pane_sidebar: sidebar,
        pane_content: content,
        row_sidebar: sidebar,
        row_content: content,
        pane_blur: 0.0,
        raised: Color::srgb(0x282438),
        hairline: Color::srgb(0x342f47),
        text,
        text_muted: Color::srgb(0xb3adc7),
        text_faint: Color::srgb(0x9e97b5),
        accent,
        accent_text: Color::srgb(0x0f0c1a),
        selection: accent.alpha(0.28),
        backdrop: Color::BLACK.alpha(0.4),
        skeleton: Color::srgb(0x2b273d),
        online: Color::srgb(0x55cc92),
        offline: Color::srgb(0x8881a1),
        warning: Color::srgb(0xe8b256),
        danger: Color::srgb(0xf27874),
        code_bg: Color::srgb(0x15131f),
        mention_bg: Color::srgb(0x382e63),
        mention_text: Color::srgb(0xd8cfff),
        syntax_keyword: Color::srgb(0xd69ef2),
        syntax_string: Color::srgb(0xbfe892),
        syntax_comment: Color::srgb(0x978fb5),
        syntax_number: Color::srgb(0xf79574),
        syntax_function: Color::srgb(0x85b2ff),
        syntax_type: Color::srgb(0xfacc6e),
        syntax_builtin: Color::srgb(0x85e0f0),
        avatar_bg: [0x584294, 0x3b4a8c, 0x7a3b61, 0x2f6650, 0x7a4a2a, 0x2b5f78].map(Color::srgb),
        avatar_text: text,
    }
}

fn iris_light() -> Palette {
    let sidebar = Color::srgb(0xf2effa);
    let content = Color::srgb(0xfaf9fe);
    let accent = Color::srgb(0x5738c4);
    Palette {
        is_dark: false,
        window: Color::srgb(0xe8e3f5),
        sidebar,
        content,
        pane_sidebar: sidebar,
        pane_content: content,
        row_sidebar: sidebar,
        row_content: content,
        pane_blur: 0.0,
        raised: Color::srgb(0xeae5f5),
        hairline: Color::srgb(0xd4cde6),
        text: Color::srgb(0x1a1626),
        text_muted: Color::srgb(0x464059),
        text_faint: Color::srgb(0x524b66),
        accent,
        accent_text: Color::srgb(0xffffff),
        selection: accent.alpha(0.20),
        backdrop: Color::BLACK.alpha(0.30),
        skeleton: Color::srgb(0xded9ec),
        online: Color::srgb(0x15663e),
        offline: Color::srgb(0x615a75),
        warning: Color::srgb(0x7c4b00),
        danger: Color::srgb(0xb52420),
        code_bg: Color::srgb(0xefecf7),
        mention_bg: Color::srgb(0xe0d9fa),
        mention_text: Color::srgb(0x3b228c),
        syntax_keyword: Color::srgb(0x7326a6),
        syntax_string: Color::srgb(0x1b6634),
        syntax_comment: Color::srgb(0x57506b),
        syntax_number: Color::srgb(0xa33a0f),
        syntax_function: Color::srgb(0x1d4db8),
        syntax_type: Color::srgb(0x7a4a00),
        syntax_builtin: Color::srgb(0x0b6175),
        avatar_bg: [0x543b8f, 0x33478c, 0x7a325c, 0x24634b, 0x784621, 0x1f5b78].map(Color::srgb),
        avatar_text: Color::srgb(0xffffff),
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

    fn composite_over(fg: Color, bg: Color) -> Color {
        let a = fg.a.clamp(0.0, 1.0);
        Color {
            r: fg.r * a + bg.r * (1.0 - a),
            g: fg.g * a + bg.g * (1.0 - a),
            b: fg.b * a + bg.b * (1.0 - a),
            a: 1.0,
        }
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
}
