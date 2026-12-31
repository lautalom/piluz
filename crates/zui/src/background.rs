//! Procedural built-in window backgrounds (`Dots`, `Grid`, `Mesh`) generated as Rune [`Pixels`].
//!
//! Each pattern adapts to the active [`Palette`] so it stays harmonious in both light and dark
//! themes, and is cached in memory per `(style, preset, is_dark)` so frames never re-render pixels.

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

use rune::{Color, El, Pixels, SurfaceFit};
use zmodel::{BackgroundStyle, ThemePreset};

use crate::theme::Palette;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct PatternKey {
    style: u8,
    preset: u8,
    is_dark: bool,
}

impl PatternKey {
    fn new(style: BackgroundStyle, preset: ThemePreset, is_dark: bool) -> Option<Self> {
        let style_id = match style {
            BackgroundStyle::Dots => 1,
            BackgroundStyle::Grid => 2,
            BackgroundStyle::Mesh => 3,
            BackgroundStyle::None | BackgroundStyle::Custom => return None,
        };
        let preset_id = match preset {
            ThemePreset::Default => 0,
            ThemePreset::Paper => 1,
            ThemePreset::Grove => 2,
            ThemePreset::Ocean => 3,
            ThemePreset::Ember => 4,
            ThemePreset::Iris => 5,
        };
        Some(Self {
            style: style_id,
            preset: preset_id,
            is_dark,
        })
    }
}

/// Applies the active window background (built-in procedural pattern or decoded custom image) to
/// the root window element.
pub(crate) fn apply_window_background(
    el: El,
    style: BackgroundStyle,
    preset: ThemePreset,
    p: &Palette,
    custom: Option<&Pixels>,
) -> El {
    match style {
        BackgroundStyle::None => el,
        BackgroundStyle::Custom => match custom {
            Some(pixels) => el.pixels_fit(pixels, SurfaceFit::Fill),
            None => el,
        },
        BackgroundStyle::Dots => {
            let tile = cached_pattern(style, preset, p);
            el.pixels_tile(&tile, [24.0, 24.0])
        }
        BackgroundStyle::Grid => {
            let tile = cached_pattern(style, preset, p);
            el.pixels_tile(&tile, [32.0, 32.0])
        }
        BackgroundStyle::Mesh => {
            let mesh = cached_pattern(style, preset, p);
            el.pixels_fit(&mesh, SurfaceFit::Fill)
        }
    }
}

fn cached_pattern(style: BackgroundStyle, preset: ThemePreset, p: &Palette) -> Pixels {
    static CACHE: OnceLock<Mutex<BTreeMap<PatternKey, Pixels>>> = OnceLock::new();
    let Some(key) = PatternKey::new(style, preset, p.is_dark) else {
        return Pixels::new();
    };
    let cache = CACHE.get_or_init(|| Mutex::new(BTreeMap::new()));
    let mut guard = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard
        .entry(key)
        .or_insert_with(|| match style {
            BackgroundStyle::Dots => generate_dots(p),
            BackgroundStyle::Grid => generate_grid(p),
            BackgroundStyle::Mesh => generate_mesh(p),
            BackgroundStyle::None | BackgroundStyle::Custom => Pixels::new(),
        })
        .clone()
}

fn srgb_bytes(c: Color) -> [u8; 3] {
    let to_u8 = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    [to_u8(c.r), to_u8(c.g), to_u8(c.b)]
}

fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    let t = t.clamp(0.0, 1.0);
    (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round() as u8
}

fn generate_dots(p: &Palette) -> Pixels {
    const SIDE: u32 = 48;
    let base = srgb_bytes(p.window);
    let dot = srgb_bytes(p.accent);
    let mut rgba = vec![0u8; (SIDE * SIDE * 4) as usize];
    let center = (SIDE as f32) * 0.5;
    let radius = 2.6_f32;
    let mix = if p.is_dark { 0.42_f32 } else { 0.34_f32 };
    for y in 0..SIDE {
        for x in 0..SIDE {
            let dx = x as f32 + 0.5 - center;
            let dy = y as f32 + 0.5 - center;
            let dist = (dx * dx + dy * dy).sqrt();
            let cov = (radius + 0.8 - dist).clamp(0.0, 1.0);
            let t = cov * mix;
            let idx = ((y * SIDE + x) * 4) as usize;
            rgba[idx] = lerp_u8(base[0], dot[0], t);
            rgba[idx + 1] = lerp_u8(base[1], dot[1], t);
            rgba[idx + 2] = lerp_u8(base[2], dot[2], t);
            rgba[idx + 3] = 255;
        }
    }
    Pixels::from_rgba(SIDE, SIDE, rgba)
}

fn generate_grid(p: &Palette) -> Pixels {
    const SIDE: u32 = 64;
    let base = srgb_bytes(p.window);
    let line = srgb_bytes(p.accent);
    let mut rgba = vec![0u8; (SIDE * SIDE * 4) as usize];
    let mix = if p.is_dark { 0.28_f32 } else { 0.22_f32 };
    for y in 0..SIDE {
        for x in 0..SIDE {
            let on_line = x < 2 || y < 2;
            let t = if on_line { mix } else { 0.0 };
            let idx = ((y * SIDE + x) * 4) as usize;
            rgba[idx] = lerp_u8(base[0], line[0], t);
            rgba[idx + 1] = lerp_u8(base[1], line[1], t);
            rgba[idx + 2] = lerp_u8(base[2], line[2], t);
            rgba[idx + 3] = 255;
        }
    }
    Pixels::from_rgba(SIDE, SIDE, rgba)
}

fn generate_mesh(p: &Palette) -> Pixels {
    const W: u32 = 160;
    const H: u32 = 100;
    let base = srgb_bytes(p.window);
    let c1 = srgb_bytes(p.accent);
    let c2 = srgb_bytes(p.mention_bg);
    let c3 = srgb_bytes(p.online);
    let mut rgba = vec![0u8; (W * H * 4) as usize];
    let gain = if p.is_dark { 0.55_f32 } else { 0.36_f32 };
    for y in 0..H {
        let v = y as f32 / (H - 1) as f32;
        for x in 0..W {
            let u = x as f32 / (W - 1) as f32;
            let blob = |cx: f32, cy: f32, r: f32| -> f32 {
                let dx = u - cx;
                let dy = v - cy;
                let d2 = (dx * dx + dy * dy) / (r * r);
                (-d2 * 1.8).exp()
            };
            let w1 = blob(0.18, 0.22, 0.55) * gain;
            let w2 = blob(0.82, 0.78, 0.62) * (gain * 0.95);
            let w3 = blob(0.76, 0.18, 0.48) * (gain * 0.55);
            let mut r = f32::from(base[0]);
            let mut g = f32::from(base[1]);
            let mut b = f32::from(base[2]);
            for (w, c) in [(w1, c1), (w2, c2), (w3, c3)] {
                r += (f32::from(c[0]) - r) * w.clamp(0.0, 0.85);
                g += (f32::from(c[1]) - g) * w.clamp(0.0, 0.85);
                b += (f32::from(c[2]) - b) * w.clamp(0.0, 0.85);
            }
            let idx = ((y * W + x) * 4) as usize;
            rgba[idx] = r.clamp(0.0, 255.0).round() as u8;
            rgba[idx + 1] = g.clamp(0.0, 255.0).round() as u8;
            rgba[idx + 2] = b.clamp(0.0, 255.0).round() as u8;
            rgba[idx + 3] = 255;
        }
    }
    Pixels::from_rgba(W, H, rgba)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::palette;

    #[test]
    fn procedural_patterns_generate_for_light_and_dark() {
        for preset in ThemePreset::ALL {
            for dark in [true, false] {
                let p = palette(preset, dark);
                for style in [
                    BackgroundStyle::Dots,
                    BackgroundStyle::Grid,
                    BackgroundStyle::Mesh,
                ] {
                    let px = cached_pattern(style, preset, &p);
                    let (w, h) = px.size();
                    assert!(w > 0 && h > 0, "{preset:?}/{dark}/{style:?}");
                }
            }
        }
    }
}
