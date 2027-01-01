//! Dragging the edges of the Settings dialog.

use rune::{Cursor, Key, Runtime};

use crate::PiluzViewState;
use crate::i18n::translated_and_english_locales;
use crate::layout_tests::{
    SHORT, TILED, assert_audit_clean, element, press, resize, settle, show, sized, within,
};
use crate::settings::SettingsSection;
use crate::tests::frames;

type Window = Runtime<PiluzViewState>;

const WIDE: (f32, f32) = (1400.0, 900.0);
const DIALOG: &str = "settings-backdrop/settings";

fn settings_at(section: SettingsSection) -> PiluzViewState {
    let mut v = PiluzViewState::demo_daily_driver();
    v.open_settings_at(section);
    v
}

fn window(size: (f32, f32)) -> Window {
    sized(settings_at(SettingsSection::Appearance), size)
}

fn size(rt: &Window) -> (f32, f32) {
    let [_, _, w, h] = element(rt, DIALOG).rect;
    (w, h)
}

fn handle(rt: &Window, name: &str) -> (f32, f32) {
    let [x, y, w, h] = element(rt, &format!("settings/{name}")).rect;
    (x + w / 2.0, y + h / 2.0)
}

/// Presses `name`, moves the pointer by `(dx, dy)`, and returns where it is, still held.
fn hold(rt: &mut Window, name: &str, dx: f32, dy: f32) -> (f32, f32) {
    let (x, y) = handle(rt, name);
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    frames(rt, 1);
    rt.pointer_move(x + dx / 2.0, y + dy / 2.0);
    frames(rt, 1);
    rt.pointer_move(x + dx, y + dy);
    frames(rt, 1);
    (x + dx, y + dy)
}

fn drag(rt: &mut Window, name: &str, dx: f32, dy: f32) {
    let (x, y) = hold(rt, name, dx, dy);
    rt.pointer_up(x, y);
    settle(rt);
}

#[test]
fn the_dialog_follows_each_handle_and_stays_centred() {
    for (name, dx, dy, expected) in [
        ("resize-right", 40.0, 30.0, (740.0, 500.0)),
        ("resize-left", -40.0, 30.0, (740.0, 500.0)),
        ("resize-bottom", 30.0, 40.0, (660.0, 580.0)),
        ("resize-top", 30.0, -40.0, (660.0, 580.0)),
        ("resize-corner", 40.0, 30.0, (740.0, 560.0)),
        ("resize-corner", -30.0, -40.0, (600.0, 420.0)),
    ] {
        let mut rt = window(WIDE);
        assert_eq!(size(&rt), (660.0, 500.0));
        let before = handle(&rt, name);
        let (x, y) = hold(&mut rt, name, dx, dy);
        assert_eq!(size(&rt), expected, "{name}: while held");
        let [left, top, w, h] = element(&rt, DIALOG).rect;
        assert_eq!(
            (left + w / 2.0, top + h / 2.0),
            (WIDE.0 / 2.0, WIDE.1 / 2.0),
            "{name}"
        );
        let now = handle(&rt, name);
        if name == "resize-right" || name == "resize-left" {
            assert_eq!(now.0, before.0 + dx, "{name}: under the pointer");
        }
        rt.pointer_up(x, y);
        settle(&mut rt);
        assert_eq!(size(&rt), expected, "{name}: let go");
    }
}

#[test]
fn the_size_stays_within_the_window_and_the_least_the_dialog_needs() {
    let mut rt = window(WIDE);
    drag(&mut rt, "resize-corner", 2000.0, 2000.0);
    assert_eq!(size(&rt), (1368.0, 828.0));
    drag(&mut rt, "resize-corner", -2000.0, -2000.0);
    assert_eq!(size(&rt), (480.0, 320.0));
}

#[test]
fn a_chosen_size_outlives_the_dialog_and_a_smaller_window() {
    let mut rt = window(WIDE);
    drag(&mut rt, "resize-corner", 100.0, 100.0);
    assert_eq!(size(&rt), (860.0, 700.0));
    resize(&mut rt, SHORT);
    assert_eq!(size(&rt), (860.0, 467.0));
    resize(&mut rt, WIDE);
    assert_eq!(size(&rt), (860.0, 700.0));
    rt.update(|s, _| s.close_settings());
    settle(&mut rt);
    rt.update(|s, _| s.open_settings());
    settle(&mut rt);
    assert_eq!(size(&rt), (860.0, 700.0));
}

#[test]
fn a_drag_of_one_edge_leaves_the_other_side_to_the_window() {
    // The window cuts the default height short, and dragging the width must not keep that.
    let mut rt = window(SHORT);
    drag(&mut rt, "resize-right", 20.0, 0.0);
    assert_eq!(size(&rt), (700.0, 467.0));
    resize(&mut rt, WIDE);
    assert_eq!(size(&rt), (700.0, 500.0));
}

#[test]
fn escape_gives_the_drag_up_and_a_double_click_the_default() {
    let mut rt = window(WIDE);
    let (x, y) = hold(&mut rt, "resize-corner", 60.0, 60.0);
    press(&mut rt, Key::Escape);
    rt.pointer_up(x, y);
    settle(&mut rt);
    assert!(rt.state.is_settings_open());
    assert_eq!(size(&rt), (660.0, 500.0));

    drag(&mut rt, "resize-corner", 60.0, 60.0);
    assert_eq!(size(&rt), (780.0, 620.0));
    let (x, y) = handle(&rt, "resize-corner");
    for _ in 0..2 {
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        frames(&mut rt, 1);
    }
    settle(&mut rt);
    assert_eq!(size(&rt), (660.0, 500.0));
}

#[test]
fn the_pointer_shows_which_way_a_handle_goes() {
    let mut rt = window(WIDE);
    for (name, cursor) in [
        ("resize-left", Cursor::ResizeEw),
        ("resize-right", Cursor::ResizeEw),
        ("resize-top", Cursor::ResizeNs),
        ("resize-bottom", Cursor::ResizeNs),
        ("resize-corner", Cursor::ResizeNwse),
    ] {
        let (x, y) = handle(&rt, name);
        rt.pointer_move(x, y);
        frames(&mut rt, 1);
        assert_eq!(rt.cursor(), cursor, "{name}");
    }
    // Too narrow a window leaves the width nowhere to go.
    let mut rt = window(TILED);
    assert_eq!(size(&rt).0, TILED.0 - 32.0);
    let (x, y) = handle(&rt, "resize-right");
    rt.pointer_move(x, y);
    frames(&mut rt, 1);
    assert_eq!(rt.cursor(), Cursor::Default);
}

#[test]
fn every_section_fits_the_smallest_dialog_in_every_locale() {
    let mut rt = window(WIDE);
    for locale in translated_and_english_locales() {
        for section in SettingsSection::ALL {
            let mut v = settings_at(section);
            v.set_locale(locale);
            show(&mut rt, v);
            drag(&mut rt, "resize-corner", -2000.0, -2000.0);
            let what = format!("{locale} {}", section.key());
            assert_eq!(size(&rt), (480.0, 320.0), "{what}");
            let card = element(&rt, DIALOG).rect;
            for part in ["settings-tabs", "settings-body", "settings-close"] {
                assert!(within(element(&rt, part).rect, card), "{what}: {part}");
            }
            assert_audit_clean(&rt, &what);
        }
    }
}
