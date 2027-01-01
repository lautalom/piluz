//! The size of the Settings dialog, and the handles on its edges that change it.
//!
//! The dialog is centred, so each edge moves half as far as its size changes. A drag therefore
//! grows it by twice the pointer's travel, which keeps the dragged edge under the pointer. The
//! size is kept while Piluz runs and is not saved.

use rune::{Cursor, Drag, El, Icon, Orientation, Phase, el, icon};

use crate::i18n::t;
use crate::state::{HasViewState, PiluzViewState};
use crate::theme::Palette;

pub(crate) const DIALOG_WIDTH: f32 = 660.0;
pub(crate) const DIALOG_HEIGHT: f32 = 500.0;
pub(crate) const DIALOG_MIN_WIDTH: f32 = 480.0;
pub(crate) const DIALOG_MIN_HEIGHT: f32 = 320.0;
/// The most of the window's height the dialog takes.
pub(crate) const DIALOG_MAX_HEIGHT_FRACTION: f32 = 0.92;
/// What the backdrop keeps free on the two sides together.
const BACKDROP_SIDES: f32 = 32.0;
/// How wide an edge's handle is, inside the dialog's padding.
const HANDLE: f32 = 7.0;
const CORNER: f32 = 18.0;
/// A second click that travels farther than this is a drag, as Rune counts clicks.
const CLICK_TRAVEL: f32 = 4.0;

static GRIP: Icon = Icon {
    name: "piluz-resize-grip",
    view: 12.0,
    body: r#"<path d="M10 3L3 10M10 7L7 10" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/>"#,
};

/// The width and height of the dialog the user chose. `None` is the default.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct DialogSize {
    width: Option<f32>,
    height: Option<f32>,
}

/// A handle that is held down.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct DialogDrag {
    /// The size on screen at the press.
    start: (f32, f32),
    /// The size on screen now.
    size: (f32, f32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Handle {
    Left,
    Right,
    Top,
    Bottom,
    Corner,
}

impl Handle {
    /// How far the width and the height grow for each point the pointer travels.
    fn growth(self) -> (f32, f32) {
        match self {
            Self::Left => (-2.0, 0.0),
            Self::Right => (2.0, 0.0),
            Self::Top => (0.0, -2.0),
            Self::Bottom => (0.0, 2.0),
            Self::Corner => (2.0, 2.0),
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Left => "resize-left",
            Self::Right => "resize-right",
            Self::Top => "resize-top",
            Self::Bottom => "resize-bottom",
            Self::Corner => "resize-corner",
        }
    }
}

/// The least and most of one side. A window with no room for `min` gives all it has.
fn bounds(min: f32, room: f32) -> (f32, f32) {
    let max = room.floor().max(0.0);
    (min.min(max), max)
}

fn width_bounds(window_width: f32) -> (f32, f32) {
    bounds(DIALOG_MIN_WIDTH, window_width - BACKDROP_SIDES)
}

fn height_bounds(window_height: f32) -> (f32, f32) {
    bounds(
        DIALOG_MIN_HEIGHT,
        window_height * DIALOG_MAX_HEIGHT_FRACTION,
    )
}

fn clamp((width, height): (f32, f32), window: (f32, f32)) -> (f32, f32) {
    let (min_w, max_w) = width_bounds(window.0);
    let (min_h, max_h) = height_bounds(window.1);
    (
        width.round().clamp(min_w, max_w),
        height.round().clamp(min_h, max_h),
    )
}

impl PiluzViewState {
    /// The size of the dialog in a window of size `window`. A chosen size the window has no room
    /// for is kept, and comes back with the room.
    pub(crate) fn settings_size_in(&self, window: (f32, f32)) -> (f32, f32) {
        if let Some(drag) = self.settings_drag {
            return clamp(drag.size, window);
        }
        let chosen = (
            self.settings_size.width.unwrap_or(DIALOG_WIDTH),
            self.settings_size.height.unwrap_or(DIALOG_HEIGHT),
        );
        clamp(chosen, window)
    }
}

fn drag_handle<S: HasViewState>(
    s: &mut S,
    d: &mut Drag,
    handle: Handle,
    drawn: (f32, f32),
    window: (f32, f32),
) {
    let v = s.view_state_mut();
    let (grow_w, grow_h) = handle.growth();
    if d.phase == Phase::Down {
        v.settings_drag = Some(DialogDrag {
            start: drawn,
            size: drawn,
        });
        return;
    }
    let Some(DialogDrag { start, .. }) = v.settings_drag else {
        return;
    };
    let next = clamp((start.0 + grow_w * d.dx, start.1 + grow_h * d.dy), window);
    if d.phase != Phase::Up {
        v.settings_drag = Some(DialogDrag { start, size: next });
        return;
    }
    v.settings_drag = None;
    if d.cancelled() || d.escaped() {
        return;
    }
    let reset = d.clicks >= 2 && d.dx.abs() <= CLICK_TRAVEL && d.dy.abs() <= CLICK_TRAVEL;
    if grow_w != 0.0 {
        if reset {
            v.settings_size.width = None;
        } else if next.0 != start.0 {
            v.settings_size.width = Some(next.0);
        }
    }
    if grow_h != 0.0 {
        if reset {
            v.settings_size.height = None;
        } else if next.1 != start.1 {
            v.settings_size.height = Some(next.1);
        }
    }
}

/// The handles of a dialog drawn `size` large, to add to its card. They are out of the layout and
/// inside its padding.
pub(crate) fn resize_handles<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    size: (f32, f32),
    window: (f32, f32),
) -> [El; 5] {
    let tr = v.tr();
    let (min_w, max_w) = width_bounds(window.0);
    let (min_h, max_h) = height_bounds(window.1);
    let cursor = |fixed: bool, cursor: Cursor| if fixed { Cursor::Default } else { cursor };
    let handle = |handle: Handle| {
        let (value, min, max) = match handle {
            Handle::Top | Handle::Bottom => (size.1, min_h, max_h),
            Handle::Left | Handle::Right | Handle::Corner => (size.0, min_w, max_w),
        };
        let label = match handle {
            Handle::Left | Handle::Right => t!(tr, "settings.resize_width"),
            Handle::Top | Handle::Bottom => t!(tr, "settings.resize_height"),
            Handle::Corner => t!(tr, "settings.resize"),
        };
        el().key(handle.key())
            .role("separator")
            .label(label)
            .range_value(f64::from(value), f64::from(min), f64::from(max))
            // Too narrow a target for a Tab stop.
            .focusable(false)
            .on_drag(move |s: &mut S, d: &mut Drag, tx| {
                tx.instant();
                drag_handle(s, d, handle, size, window);
            })
    };
    let (fixed_w, fixed_h) = (max_w <= min_w, max_h <= min_h);
    let side = |which: Handle, left: Option<f32>, right: Option<f32>| {
        handle(which)
            .orientation(Orientation::Vertical)
            .pin(left, Some(CORNER), right, Some(CORNER))
            .w(HANDLE)
            .cursor(cursor(fixed_w, Cursor::ResizeEw))
    };
    let end = |which: Handle, top: Option<f32>, bottom: Option<f32>| {
        handle(which)
            .orientation(Orientation::Horizontal)
            .pin(Some(CORNER), top, Some(CORNER), bottom)
            .h(HANDLE)
            .cursor(cursor(fixed_h, Cursor::ResizeNs))
    };
    let corner = handle(Handle::Corner)
        .pin(None, None, Some(0.0), Some(0.0))
        .size(CORNER, CORNER)
        .center()
        .cursor(cursor(fixed_w && fixed_h, Cursor::ResizeNwse))
        .child(
            icon(&GRIP, 12.0)
                .key("grip")
                .color(p.text_faint)
                .a11y_hidden(),
        );
    [
        side(Handle::Left, Some(0.0), None),
        side(Handle::Right, None, Some(0.0)),
        end(Handle::Top, Some(0.0), None),
        end(Handle::Bottom, None, Some(0.0)),
        corner,
    ]
}
