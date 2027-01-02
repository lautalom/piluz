//! A stress matrix for layout and contrast: window sizes, font zooms, locales and window
//! backgrounds.
//!
//! [`sweep`] draws one view in every [`Cell`], runs the caller's checks on it and then Rune's
//! accessibility audit:
//!
//! ```ignore
//! sweep(&ALL_BACKGROUNDS, |_| PiluzViewState::demo_appearance(), |rt, what| {
//!     assert_controls_contained(rt, what, "settings-body");
//! });
//! ```
//!
//! The audit's contrast rule measures text against the solid fills behind it. It does not read
//! the pixels of a wallpaper.

use rune::{ElementInfo, Pixels, Runtime};

use crate::layout_tests::{
    TILED, assert_apart, assert_audit_clean, element, settle, show, sized, within,
};
use crate::{BackgroundStrength, BackgroundStyle, PiluzViewState, demo_channels_app_state};

pub(crate) const SIZES: [(f32, f32); 3] = [(380.0, 508.0), TILED, (941.0, 700.0)];
pub(crate) const ZOOMS: [u16; 2] = [100, 150];
pub(crate) const LOCALES: [&str; 4] = ["en", "es", "it", "pt"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Background {
    Solid,
    Mesh(BackgroundStrength),
    Custom(BackgroundStrength),
}

/// Backgrounds that need no custom image.
pub(crate) const BUILT_IN_BACKGROUNDS: [Background; 3] = [
    Background::Solid,
    Background::Mesh(BackgroundStrength::Subtle),
    Background::Mesh(BackgroundStrength::Balanced),
];

pub(crate) const ALL_BACKGROUNDS: [Background; 5] = [
    Background::Solid,
    Background::Mesh(BackgroundStrength::Subtle),
    Background::Mesh(BackgroundStrength::Balanced),
    Background::Custom(BackgroundStrength::Subtle),
    Background::Custom(BackgroundStrength::Balanced),
];

#[derive(Debug, Clone, Copy)]
pub(crate) struct Cell {
    pub(crate) size: (f32, f32),
    pub(crate) zoom: u16,
    pub(crate) locale: &'static str,
    pub(crate) background: Background,
}

/// Gives `v` a custom background image, which stays until something clears it.
pub(crate) fn add_custom_image(v: &mut PiluzViewState) {
    v.set_custom_background(Some(Pixels::from_rgba(4, 4, vec![128; 4 * 4 * 4])));
}

impl Cell {
    fn apply(&self, v: &mut PiluzViewState) {
        v.set_locale(self.locale);
        v.shared.prefs.font_size_percent = Some(self.zoom);
        let (style, strength) = match self.background {
            Background::Solid => (BackgroundStyle::None, BackgroundStrength::default()),
            Background::Mesh(strength) => (BackgroundStyle::Mesh, strength),
            Background::Custom(strength) => {
                add_custom_image(v);
                (BackgroundStyle::Custom, strength)
            }
        };
        v.shared.prefs.background = style;
        v.shared.prefs.background_strength = strength;
    }
}

/// Draws `base` in every size, zoom, locale and background of `backgrounds`. After `check`, which
/// may scroll what it wants audited into view, the accessibility audit must be clean. The second
/// argument of `check` names the cell for assertion messages.
pub(crate) fn sweep(
    backgrounds: &[Background],
    base: impl Fn(&Cell) -> PiluzViewState,
    mut check: impl FnMut(&mut Runtime<PiluzViewState>, &Cell, &str),
) {
    for size in SIZES {
        let mut rt: Option<Runtime<PiluzViewState>> = None;
        for zoom in ZOOMS {
            for locale in LOCALES {
                for &background in backgrounds {
                    let cell = Cell {
                        size,
                        zoom,
                        locale,
                        background,
                    };
                    let mut v = base(&cell);
                    cell.apply(&mut v);
                    // One window per size: its first frame costs far more than the rest.
                    let rt = match &mut rt {
                        Some(rt) => {
                            show(rt, v);
                            rt
                        }
                        None => rt.insert(sized(v, size)),
                    };
                    let what = format!("{cell:?}");
                    check(rt, &cell, &what);
                    assert_audit_clean(rt, &what);
                }
            }
        }
    }
}

const CONTROL_ROLES: [&str; 7] = [
    "button", "link", "checkbox", "switch", "tab", "radio", "textbox",
];

fn is_control(e: &ElementInfo) -> bool {
    CONTROL_ROLES.contains(&e.role)
}

/// Fails if a control under `container` starts left of it or ends right of it, or if there are
/// none to check.
pub(crate) fn assert_controls_contained(rt: &Runtime<PiluzViewState>, what: &str, container: &str) {
    let outer = element(rt, container);
    let [left, _, width, _] = outer.rect;
    let under = format!("{}/", outer.path);
    let mut found = 0;
    for e in rt.elements() {
        if e.exiting || !e.path.starts_with(&under) || !is_control(&e) {
            continue;
        }
        found += 1;
        let [x, _, w, _] = e.rect;
        assert!(
            x >= left - 0.5 && x + w <= left + width + 0.5,
            "{what}: {} {:?} leaves {container} {:?}",
            e.path,
            e.rect,
            outer.rect
        );
    }
    assert!(found > 0, "{what}: no controls under {container}");
}

/// Fails unless the vertical centres of all of `keys` line up.
pub(crate) fn assert_same_row(rt: &Runtime<PiluzViewState>, what: &str, keys: &[&str]) {
    let centres: Vec<(&str, f32)> = keys
        .iter()
        .map(|key| {
            let [_, y, _, h] = element(rt, key).rect;
            (*key, y + h / 2.0)
        })
        .collect();
    let Some((_, first)) = centres.first() else {
        return;
    };
    assert!(
        centres.iter().all(|(_, y)| (y - first).abs() <= 0.5),
        "{what}: not on one row: {centres:?}"
    );
}

/// The style chips and image buttons that Settings draws, with or without a custom image.
fn background_controls(has_image: bool) -> Vec<&'static str> {
    let mut keys = vec![
        "background-none",
        "background-dots",
        "background-grid",
        "background-mesh",
        "background-choose",
    ];
    if has_image {
        keys.extend(["background-custom", "background-remove"]);
    }
    keys
}

/// Scrolls Settings until the button `key` is inside the body.
fn scroll_into_body(rt: &mut Runtime<PiluzViewState>, what: &str, key: &str) {
    let body = element(rt, "settings-body").rect;
    let (x, y) = (body[0] + body[2] / 2.0, body[1] + body[3] / 2.0);
    rt.wheel(x, y, 10_000.0);
    settle(rt);
    for _ in 0..40 {
        if within(element(rt, key).rect, body) {
            return;
        }
        rt.wheel(x, y, -60.0);
        settle(rt);
    }
    panic!("{what}: {key} never came into view");
}

fn check_appearance(rt: &mut Runtime<PiluzViewState>, what: &str, has_image: bool) {
    let last = if has_image {
        "background-remove"
    } else {
        "background-choose"
    };
    scroll_into_body(rt, what, last);
    assert_controls_contained(rt, what, "settings-body");
    let row = element(rt, "background-row").rect;
    let keys = background_controls(has_image);
    assert_apart(rt, what, row, &keys);
    let group = element(rt, "backgrounds");
    assert_eq!(group.role, "radiogroup", "{what}");
    for key in ["background-choose", "background-remove"] {
        if keys.contains(&key) {
            let button = element(rt, key);
            assert!(
                !button.path.starts_with(&format!("{}/", group.path)),
                "{what}: {key} is inside the radiogroup"
            );
            let label = element(rt, &format!("{key}/text"));
            assert!(!label.text_cut, "{what}: {key} is cut");
        }
    }
}

#[test]
fn appearance_without_a_custom_image_holds_up_across_the_matrix() {
    sweep(
        &BUILT_IN_BACKGROUNDS,
        |_| PiluzViewState::demo_appearance(),
        |rt, cell, what| {
            check_appearance(rt, what, false);
            // At the default dialog width only English fits on one row.
            if cell.size.0 > 700.0 && cell.zoom == 100 && cell.locale == "en" {
                assert_same_row(rt, what, &background_controls(false));
            }
        },
    );
}

#[test]
fn appearance_with_a_custom_image_holds_up_across_the_matrix() {
    sweep(
        &ALL_BACKGROUNDS,
        |_| {
            let mut v = PiluzViewState::demo_appearance();
            add_custom_image(&mut v);
            v
        },
        |rt, _, what| check_appearance(rt, what, true),
    );
}

#[test]
fn the_background_buttons_sit_beside_the_styles_in_a_widened_dialog() {
    let window = (1400.0, 900.0);
    let mut rt = sized(PiluzViewState::demo_appearance(), window);
    for locale in LOCALES {
        for has_image in [false, true] {
            let what = format!("{locale} image: {has_image}");
            let mut v = PiluzViewState::demo_appearance();
            v.set_locale(locale);
            if has_image {
                add_custom_image(&mut v);
            }
            show(&mut rt, v);
            // Dragging the right edge grows the centred dialog by twice the travel.
            let [x, y, w, h] = element(&rt, "settings/resize-right").rect;
            let (x, y) = (x + w / 2.0, y + h / 2.0);
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            settle(&mut rt);
            rt.pointer_move(x + 220.0, y);
            settle(&mut rt);
            rt.pointer_up(x + 220.0, y);
            settle(&mut rt);
            let dialog = element(&rt, "settings-backdrop/settings").rect;
            assert_eq!(dialog[2], 1100.0, "{what}");
            check_appearance(&mut rt, &what, has_image);
            assert_same_row(&rt, &what, &background_controls(has_image));
            assert_audit_clean(&rt, &what);
        }
    }
}

#[test]
fn the_sidebar_holds_up_across_the_matrix() {
    let app = demo_channels_app_state();
    sweep(
        &ALL_BACKGROUNDS,
        |cell| {
            let mut v = PiluzViewState::from_app_state(&app);
            v.set_locale(cell.locale);
            v.sync_from_app_state(&app);
            // Narrow windows show the sidebar only when asked to.
            v.sidebar_open = Some(true);
            v
        },
        |rt, _, what| assert_controls_contained(rt, what, "panes/sidebar"),
    );
}
