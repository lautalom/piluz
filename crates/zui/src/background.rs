//! Procedural built-in window backgrounds (`Dots`, `Grid`, `Mesh`) generated as Rune [`Pixels`].
//!
//! Each theme preset renders its own visual signature (from risograph sun washes to underwater
//! caustics, canopy aurora, solar eclipse plumes, and astral vortices) so every theme feels like
//! its own atmosphere in both light and dark modes. Tiles and meshes are cached in memory per
//! `(style, preset, is_dark)` so frames never re-render pixels.

use std::collections::HashMap;
use std::f32::consts::TAU;
use std::sync::{Mutex, OnceLock};

use rune::{Color, El, Pixels, SurfaceFit};
use zmodel::{BackgroundStyle, ThemePreset};

use crate::theme::Palette;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct PatternKey {
    style: BackgroundStyle,
    preset: ThemePreset,
    is_dark: bool,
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
            el.pixels_tile(&tile, [32.0, 32.0])
        }
        BackgroundStyle::Grid => {
            let tile = cached_pattern(style, preset, p);
            el.pixels_tile(&tile, [36.0, 36.0])
        }
        BackgroundStyle::Mesh => {
            let mesh = cached_pattern(style, preset, p);
            el.pixels_fit(&mesh, SurfaceFit::Fill)
        }
    }
}

/// Returns the cached procedural artwork for `style` and `preset`, used by Settings theme cards
/// and background previews.
pub(crate) fn preview_pattern(style: BackgroundStyle, preset: ThemePreset, p: &Palette) -> Pixels {
    cached_pattern(style, preset, p)
}

/// Returns a cached 160x1 horizontal 3-stop gradient strip for a theme's top prism rim.
pub(crate) fn prism_rim(preset: ThemePreset, p: &Palette) -> Pixels {
    static CACHE: OnceLock<Mutex<HashMap<(ThemePreset, bool), Pixels>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard
        .entry((preset, p.is_dark))
        .or_insert_with(|| {
            const W: u32 = 160;
            let c0 = srgb_f32(p.atmosphere[0]);
            let c1 = srgb_f32(p.atmosphere[1]);
            let c2 = srgb_f32(p.atmosphere[2]);
            let mut rgba = vec![0u8; (W * 4) as usize];
            for x in 0..W {
                let u = x as f32 / (W - 1) as f32;
                let mut rgb = if u < 0.5 {
                    let mut out = c0;
                    blend(&mut out, c1, u * 2.0);
                    out
                } else {
                    let mut out = c1;
                    blend(&mut out, c2, (u - 0.5) * 2.0);
                    out
                };
                let edge = 1.0 - (u * 2.0 - 1.0).powi(6) * 0.12;
                rgb[0] *= edge;
                rgb[1] *= edge;
                rgb[2] *= edge;
                write_px(&mut rgba, (x * 4) as usize, rgb);
            }
            Pixels::from_rgba(W, 1, rgba)
        })
        .clone()
}

#[cfg(test)]
pub(crate) fn test_mesh_rgba(preset: ThemePreset, p: &Palette) -> (u32, u32, Vec<u8>) {
    generate_mesh_rgba(preset, p)
}

fn cached_pattern(style: BackgroundStyle, preset: ThemePreset, p: &Palette) -> Pixels {
    static CACHE: OnceLock<Mutex<HashMap<PatternKey, Pixels>>> = OnceLock::new();
    if matches!(style, BackgroundStyle::None | BackgroundStyle::Custom) {
        return Pixels::new();
    }
    let key = PatternKey {
        style,
        preset,
        is_dark: p.is_dark,
    };
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard
        .entry(key)
        .or_insert_with(|| match style {
            BackgroundStyle::Dots => {
                let (w, h, rgba) = generate_dots_rgba(preset, p);
                Pixels::from_rgba(w, h, rgba)
            }
            BackgroundStyle::Grid => {
                let (w, h, rgba) = generate_grid_rgba(preset, p);
                Pixels::from_rgba(w, h, rgba)
            }
            BackgroundStyle::Mesh => {
                let (w, h, rgba) = generate_mesh_rgba(preset, p);
                Pixels::from_rgba(w, h, rgba)
            }
            BackgroundStyle::None | BackgroundStyle::Custom => Pixels::new(),
        })
        .clone()
}

fn srgb_f32(c: Color) -> [f32; 3] {
    [
        c.r.clamp(0.0, 1.0) * 255.0,
        c.g.clamp(0.0, 1.0) * 255.0,
        c.b.clamp(0.0, 1.0) * 255.0,
    ]
}

fn blend(dst: &mut [f32; 3], src: [f32; 3], t: f32) {
    let t = t.clamp(0.0, 0.92);
    dst[0] += (src[0] - dst[0]) * t;
    dst[1] += (src[1] - dst[1]) * t;
    dst[2] += (src[2] - dst[2]) * t;
}

fn write_px(rgba: &mut [u8], idx: usize, rgb: [f32; 3]) {
    rgba[idx] = rgb[0].clamp(0.0, 255.0).round() as u8;
    rgba[idx + 1] = rgb[1].clamp(0.0, 255.0).round() as u8;
    rgba[idx + 2] = rgb[2].clamp(0.0, 255.0).round() as u8;
    rgba[idx + 3] = 255;
}

fn blob(u: f32, v: f32, cx: f32, cy: f32, rx: f32, ry: f32) -> f32 {
    let dx = (u - cx) / rx;
    let dy = (v - cy) / ry;
    (-(dx * dx + dy * dy) * 1.8).exp()
}

fn generate_dots_rgba(preset: ThemePreset, p: &Palette) -> (u32, u32, Vec<u8>) {
    const SIDE: u32 = 64;
    let side_f = SIDE as f32;
    let base = srgb_f32(p.window);
    let c0 = srgb_f32(p.atmosphere[0]);
    let c1 = srgb_f32(p.atmosphere[1]);
    let c2 = srgb_f32(p.atmosphere[2]);
    let mix = if p.is_dark { 0.50_f32 } else { 0.42_f32 };
    let mut rgba = vec![0u8; (SIDE * SIDE * 4) as usize];

    for y in 0..SIDE {
        for x in 0..SIDE {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let dx = fx - side_f * 0.5;
            let dy = fy - side_f * 0.5;
            let mut rgb = base;

            match preset {
                ThemePreset::Default => {
                    let dist = dx.hypot(dy);
                    let cov = (3.2 - dist).clamp(0.0, 1.0);
                    blend(&mut rgb, c0, cov * mix);
                }
                ThemePreset::Paper => {
                    // Risograph offset halftone: warm primary dot plus fine staggered ink grain.
                    let d1 = (fx - 20.0).hypot(fy - 20.0);
                    let d2 = (fx - 52.0).hypot(fy - 52.0);
                    let cov1 = (3.8 - d1).clamp(0.0, 1.0);
                    let cov2 = (2.3 - d2).clamp(0.0, 1.0);
                    blend(&mut rgb, c0, cov1 * mix);
                    blend(&mut rgb, c1, cov2 * mix * 0.85);
                }
                ThemePreset::Grove => {
                    // Twin drifting botanical spores with a faint luminous halo.
                    let d1 = (fx - 22.0).hypot(fy - 26.0);
                    let d2 = (fx - 46.0).hypot(fy - 44.0);
                    let halo = (-(d1 * d1) / 36.0).exp() * 0.22;
                    let cov1 = (3.3 - d1).clamp(0.0, 1.0);
                    let cov2 = (2.2 - d2).clamp(0.0, 1.0);
                    blend(&mut rgb, c0, (halo + cov1) * mix);
                    blend(&mut rgb, c2, cov2 * mix * 0.9);
                }
                ThemePreset::Ocean => {
                    // Bioluminescent bubble ring with a tiny pelagic droplet.
                    let d1 = dx.hypot(dy);
                    let ring = (1.6 - (d1 - 5.2).abs()).clamp(0.0, 1.0);
                    let drop = (1.9 - (fx - 14.0).hypot(fy - 18.0)).clamp(0.0, 1.0);
                    blend(&mut rgb, c0, ring * mix);
                    blend(&mut rgb, c2, drop * mix * 0.85);
                }
                ThemePreset::Ember => {
                    // Rotated diamond ember spark with a glowing crimson aura.
                    let manhattan = dx.abs() + dy.abs();
                    let diamond = (4.8 - manhattan).clamp(0.0, 1.0);
                    let aura = (-(dx * dx + dy * dy) / 48.0).exp() * 0.28;
                    blend(&mut rgb, c1, aura * mix);
                    blend(&mut rgb, c0, diamond * mix);
                }
                ThemePreset::Iris => {
                    // Four-point astral starlight glint with a secondary cyan pinprick.
                    let ax = dx.abs();
                    let ay = dy.abs();
                    let star = (1.6 - (ax * ay).sqrt()).clamp(0.0, 1.0)
                        * (1.0 - (ax.max(ay) / 9.5).clamp(0.0, 1.0));
                    let core = (2.2 - dx.hypot(dy)).clamp(0.0, 1.0);
                    let twin = (1.8 - (fx - 14.0).hypot(fy - 50.0)).clamp(0.0, 1.0);
                    blend(&mut rgb, c0, (star * 0.85 + core) * mix);
                    blend(&mut rgb, c1, core * mix * 0.45);
                    blend(&mut rgb, c2, twin * mix * 0.85);
                }
            }

            write_px(&mut rgba, ((y * SIDE + x) * 4) as usize, rgb);
        }
    }
    (SIDE, SIDE, rgba)
}

fn generate_grid_rgba(preset: ThemePreset, p: &Palette) -> (u32, u32, Vec<u8>) {
    const SIDE: u32 = 64;
    let side_f = SIDE as f32;
    let base = srgb_f32(p.window);
    let c0 = srgb_f32(p.atmosphere[0]);
    let c1 = srgb_f32(p.atmosphere[1]);
    let c2 = srgb_f32(p.atmosphere[2]);
    let mix = if p.is_dark { 0.34_f32 } else { 0.28_f32 };
    let mut rgba = vec![0u8; (SIDE * SIDE * 4) as usize];

    for y in 0..SIDE {
        for x in 0..SIDE {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let mut rgb = base;

            match preset {
                ThemePreset::Default => {
                    let on_line = x < 2 || y < 2;
                    if on_line {
                        blend(&mut rgb, c0, mix);
                    }
                }
                ThemePreset::Paper => {
                    // Archival ledger: crisp ruled horizontal lines with faint vertical tick marks.
                    let horiz = y < 2;
                    let tick = x < 2 && (y % 8) < 3;
                    if horiz {
                        blend(&mut rgb, c0, mix * 0.95);
                    } else if tick {
                        blend(&mut rgb, c1, mix * 0.65);
                    }
                }
                ThemePreset::Grove => {
                    // Botanical diagonal lattice with luminous intersection buds.
                    let d_plus = ((fx + fy).rem_euclid(side_f) - side_f * 0.5).abs();
                    let d_minus = ((fx - fy).rem_euclid(side_f) - side_f * 0.5).abs();
                    let trellis = (1.5 - d_plus.min(d_minus)).clamp(0.0, 1.0);
                    let node = (3.0 - (fx - side_f * 0.5).hypot(fy - side_f * 0.5)).clamp(0.0, 1.0);
                    blend(&mut rgb, c0, trellis * mix * 0.85);
                    blend(&mut rgb, c2, node * mix * 1.1);
                }
                ThemePreset::Ocean => {
                    // Bathymetric sine-wave contour lines.
                    let u = fx / side_f;
                    let wave1 = side_f * 0.25 + 6.0 * (u * TAU).sin();
                    let wave2 = side_f * 0.75 + 6.0 * (u * TAU + 1.6).sin();
                    let w1 = (1.6 - (fy - wave1).abs()).clamp(0.0, 1.0);
                    let w2 = (1.5 - (fy - wave2).abs()).clamp(0.0, 1.0);
                    blend(&mut rgb, c0, w1 * mix * 1.05);
                    blend(&mut rgb, c2, w2 * mix * 0.75);
                }
                ThemePreset::Ember => {
                    // Angled volcanic chevron lattice with glowing ember vertices.
                    let half = side_f * 0.5;
                    let chev = ((fx - half).abs() + (fy - half).abs() - half).abs();
                    let line = (1.6 - chev).clamp(0.0, 1.0);
                    let vertex = (3.2 - (fx - half).hypot(fy - half)).clamp(0.0, 1.0);
                    blend(&mut rgb, c1, line * mix * 0.95);
                    blend(&mut rgb, c0, vertex * mix * 1.15);
                }
                ThemePreset::Iris => {
                    // Astral coordinate grid with duotone star-crosshairs at intersections.
                    let on_grid = x < 1 || y < 1;
                    let dx = (fx - side_f * 0.5).abs();
                    let dy = (fy - side_f * 0.5).abs();
                    let cross = ((dx < 1.2 && dy < 7.0) || (dy < 1.2 && dx < 7.0)) as u8 as f32;
                    let glint = (2.6 - dx.hypot(dy)).clamp(0.0, 1.0);
                    if on_grid {
                        blend(&mut rgb, c0, mix * 0.65);
                    }
                    blend(&mut rgb, c1, cross * mix * 1.05);
                    blend(&mut rgb, c2, glint * mix * 1.25);
                }
            }

            write_px(&mut rgba, ((y * SIDE + x) * 4) as usize, rgb);
        }
    }
    (SIDE, SIDE, rgba)
}

fn generate_mesh_rgba(preset: ThemePreset, p: &Palette) -> (u32, u32, Vec<u8>) {
    const W: u32 = 240;
    const H: u32 = 150;
    let base = srgb_f32(p.window);
    let c0 = srgb_f32(p.atmosphere[0]);
    let c1 = srgb_f32(p.atmosphere[1]);
    let c2 = srgb_f32(p.atmosphere[2]);
    let gain = if p.is_dark { 0.72_f32 } else { 0.80_f32 };
    let mut rgba = vec![0u8; (W * H * 4) as usize];

    for y in 0..H {
        let v = y as f32 / (H - 1) as f32;
        for x in 0..W {
            let u = x as f32 / (W - 1) as f32;
            let mut rgb = base;

            match preset {
                ThemePreset::Default => {
                    // Calm architectural dual-glow.
                    let g = if p.is_dark { 0.54_f32 } else { 0.36_f32 };
                    blend(&mut rgb, c0, blob(u, v, 0.18, 0.22, 0.56, 0.56) * g);
                    blend(&mut rgb, c1, blob(u, v, 0.82, 0.78, 0.62, 0.62) * g * 0.95);
                    blend(&mut rgb, c2, blob(u, v, 0.76, 0.18, 0.48, 0.48) * g * 0.55);
                }
                ThemePreset::Paper => {
                    // Sculptural risograph sun orb, concentric print halo, layered dunes, and
                    // cobalt ink-wash shadow.
                    let aspect_dx = (u - 0.78) * 1.5;
                    let aspect_dy = v - 0.26;
                    let sun_r = aspect_dx.hypot(aspect_dy);
                    let sun_disc = (1.0 - (sun_r / 0.19).powf(4.0)).clamp(0.0, 1.0);
                    let sun_halo = (-(sun_r - 0.29).powi(2) / 0.008).exp() * 0.68;
                    let dune1 =
                        ((v - (0.64 + 0.08 * (u * 4.2 + 0.5).sin())) * 10.0).clamp(0.0, 1.0);
                    let dune2 = ((v - (0.80 - 0.07 * (u * 5.6).cos())) * 10.0).clamp(0.0, 1.0);
                    let fiber =
                        ((v * 28.0 + (u * 6.0).sin() * 0.6).sin() * 0.5 + 0.5).powf(2.4) * 0.18;
                    let ink_corner = blob(u, v, 0.10, 0.18, 0.50, 0.45);

                    blend(&mut rgb, c2, (ink_corner * 0.65 + dune2 * 0.42) * gain);
                    blend(&mut rgb, c1, (dune1 * 0.62 + fiber) * gain);
                    blend(&mut rgb, c0, (sun_disc * 0.92 + sun_halo) * gain);
                }
                ThemePreset::Grove => {
                    // Bioluminescent canopy aurora curtains with orchid light-folds and glowing
                    // golden pollen bokeh spores.
                    let warp = (v * 5.5 + u * 2.8).sin() * 0.42;
                    let curtain1 =
                        (((u * 3.6 - v * 2.0 + warp) * std::f32::consts::PI).sin() * 0.5 + 0.5)
                            .powf(2.0);
                    let curtain2 =
                        (((u * 2.8 - v * 3.2 - warp * 0.9) * std::f32::consts::PI).sin() * 0.5
                            + 0.5)
                            .powf(2.4);
                    let canopy = blob(u, v, 0.54, 0.42, 0.80, 0.72);
                    let spore1 = blob(u, v, 0.22, 0.24, 0.14, 0.20);
                    let spore2 = blob(u, v, 0.80, 0.68, 0.18, 0.24);
                    let spore3 = blob(u, v, 0.64, 0.18, 0.12, 0.16);
                    let spore4 = blob(u, v, 0.36, 0.82, 0.16, 0.20);

                    blend(&mut rgb, c0, curtain1 * canopy * gain * 0.98);
                    blend(&mut rgb, c1, curtain2 * canopy * gain * 0.78);
                    blend(
                        &mut rgb,
                        c2,
                        (spore1 + spore2 * 0.85 + spore3 + spore4 * 0.7) * gain * 0.92,
                    );
                }
                ThemePreset::Ocean => {
                    // Abyssal underwater caustics and diagonal pelagic sun-shafts.
                    let w1 = (u * 11.0 + v * 4.8 + (v * 6.5).sin() * 1.15).sin().abs();
                    let w2 = (u * 7.5 - v * 8.8 + (u * 5.8).cos() * 1.25).sin().abs();
                    let caustic = (1.0 - (w1 * 0.5 + w2 * 0.5)).powf(2.2);
                    let shaft = (((u * 5.0 + v * 1.8) * std::f32::consts::PI).sin() * 0.5 + 0.5)
                        .powf(2.8)
                        * (1.0 - v * 0.65);
                    let deep_current = blob(u, v, 0.18, 0.76, 0.66, 0.56);
                    let reef_glow = blob(u, v, 0.84, 0.80, 0.50, 0.46);

                    blend(&mut rgb, c1, deep_current * gain * 0.90);
                    blend(&mut rgb, c2, reef_glow * gain * 0.82);
                    blend(&mut rgb, c0, (shaft * 0.58 + caustic * 0.92) * gain);
                }
                ThemePreset::Ember => {
                    // Total solar eclipse corona ring over rising molten magma plumes.
                    let edx = (u - 0.74) * 1.5;
                    let edy = v - 0.28;
                    let er = edx.hypot(edy);
                    let eclipse_ring = (-(er - 0.21).powi(2) / 0.0032).exp();
                    let eclipse_corona = (-(er - 0.21).powi(2) / 0.032).exp() * 0.68;
                    let magma_wave = (v + 0.14 * (u * 7.5 + (v * 4.2).sin()).sin()).clamp(0.0, 1.0);
                    let plume = magma_wave.powf(2.0);
                    let ash_violet = blob(u, v, 0.14, 0.22, 0.56, 0.50);

                    blend(&mut rgb, c2, ash_violet * gain * 0.85);
                    blend(&mut rgb, c1, (plume * 0.88 + eclipse_corona) * gain);
                    blend(
                        &mut rgb,
                        c0,
                        (eclipse_ring * 1.05 + plume * magma_wave * 0.68) * gain,
                    );
                }
                ThemePreset::Iris => {
                    // Surreal ultraviolet astral vortex with sweeping iridescent prism arms.
                    let dx = (u - 0.54) * 1.48;
                    let dy = v - 0.48;
                    let r = dx.hypot(dy);
                    let theta = dy.atan2(dx);
                    let spiral1 = ((theta * 2.0 + r * 9.0).sin() * 0.5 + 0.5).powf(1.8);
                    let spiral2 = ((theta * 3.0 - r * 7.5 + 1.1).sin() * 0.5 + 0.5).powf(2.0);
                    let envelope = (-r * 0.85).exp();
                    let star_cyan = blob(u, v, 0.16, 0.80, 0.50, 0.48);
                    let nebula_pink = blob(u, v, 0.86, 0.20, 0.48, 0.46);

                    blend(&mut rgb, c0, spiral1 * envelope * gain * 1.05);
                    blend(
                        &mut rgb,
                        c1,
                        (spiral2 * envelope * 0.85 + nebula_pink * 0.72) * gain,
                    );
                    blend(&mut rgb, c2, (star_cyan * 0.88 + spiral2 * 0.36) * gain);
                }
            }

            write_px(&mut rgba, ((y * W + x) * 4) as usize, rgb);
        }
    }
    (W, H, rgba)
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

    #[test]
    fn procedural_patterns_differ_between_every_theme_preset() {
        for dark in [true, false] {
            for style in [
                BackgroundStyle::Dots,
                BackgroundStyle::Grid,
                BackgroundStyle::Mesh,
            ] {
                let rendered: Vec<(ThemePreset, Vec<u8>)> = ThemePreset::ALL
                    .into_iter()
                    .map(|preset| {
                        let p = palette(preset, dark);
                        let (_, _, bytes) = match style {
                            BackgroundStyle::Dots => generate_dots_rgba(preset, &p),
                            BackgroundStyle::Grid => generate_grid_rgba(preset, &p),
                            BackgroundStyle::Mesh => generate_mesh_rgba(preset, &p),
                            BackgroundStyle::None | BackgroundStyle::Custom => (0, 0, Vec::new()),
                        };
                        (preset, bytes)
                    })
                    .collect();
                for (i, (a, bytes_a)) in rendered.iter().enumerate() {
                    for (b, bytes_b) in &rendered[i + 1..] {
                        assert_ne!(
                            bytes_a, bytes_b,
                            "{style:?} (dark={dark}) identical for {a:?} and {b:?}"
                        );
                    }
                }
            }
        }
    }
}
