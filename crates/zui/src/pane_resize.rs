//! The widths of the sidebar and of the Inbox's list, and the handles that change them.
//!
//! A drag moves only a guide line. The pane keeps its width until the pointer lets go, so its rows
//! are laid out again once and not on every move.

use rune::{Cursor, Direction, Drag, El, Orientation, Phase, Transition, el};

use crate::i18n::t;
use crate::settings::SettingsChange;
use crate::state::{HasViewState, PiluzViewState};
use crate::theme::{
    CONVERSATION_MIN_WIDTH, DM_LIST_WIDTH, PANE_MAX_WIDTH, PANE_MIN_WIDTH, Palette,
    SIDEBAR_MAX_FRACTION, SIDEBAR_WIDTH,
};

/// How far a handle reaches over the panes on each side of the one-point line between them, which
/// makes it 7 points wide.
const HANDLE_REACH: f32 = 3.0;
const GUIDE_WIDTH: f32 = 2.0;
/// A second click that travels farther than this is a drag, as Rune counts clicks.
const CLICK_TRAVEL: f32 = 4.0;

/// A pane whose edge can be dragged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pane {
    Sidebar,
    DmList,
}

/// A handle that is held down.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PaneDrag {
    pane: Pane,
    /// The width the pane gets if the pointer lets go now.
    width: f32,
}

/// `width` in whole points, no wider than `max` and no narrower than [`PANE_MIN_WIDTH`].
fn clamp(width: f32, max: f32) -> f32 {
    width.round().min(max.floor()).max(PANE_MIN_WIDTH)
}

/// The widest the sidebar gets in a window `window_width` wide.
fn sidebar_max(window_width: f32) -> f32 {
    PANE_MAX_WIDTH
        .min(window_width * SIDEBAR_MAX_FRACTION)
        .min(window_width - CONVERSATION_MIN_WIDTH)
}

/// The widest the Inbox's list gets beside the open Direct Message in a pane `main_width` wide.
fn dm_list_max(main_width: f32) -> f32 {
    PANE_MAX_WIDTH.min(main_width - CONVERSATION_MIN_WIDTH)
}

impl PiluzViewState {
    /// How wide the sidebar is beside the main pane, its divider included. The width the user chose
    /// is kept when the window has no room for it, and comes back with the room.
    pub(crate) fn sidebar_width_in(&self, window_width: f32) -> f32 {
        let chosen = self.sidebar_width.map_or(SIDEBAR_WIDTH, f32::from);
        clamp(chosen, sidebar_max(window_width))
    }

    /// How wide the Inbox's list is beside the open Direct Message, its divider included.
    pub(crate) fn dm_list_width_in(&self, main_width: f32) -> f32 {
        let chosen = self.dm_list_width.map_or(DM_LIST_WIDTH, f32::from);
        clamp(chosen, dm_list_max(main_width))
    }

    /// Gives `pane` the width the user chose, or its default with `None`. `app` saves it.
    fn set_pane_width(&mut self, pane: Pane, width: Option<u16>) {
        let (kept, change) = match pane {
            Pane::Sidebar => (&mut self.sidebar_width, SettingsChange::SidebarWidth(width)),
            Pane::DmList => (&mut self.dm_list_width, SettingsChange::DmListWidth(width)),
        };
        if *kept != width {
            *kept = width;
            self.pending_settings.push(change);
        }
    }
}

/// The line at the end of the sidebar, in a window `window_width` wide.
pub(crate) fn sidebar_divider<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    window_width: f32,
) -> El {
    let width = v.sidebar_width_in(window_width);
    let max = sidebar_max(window_width);
    let label = t!(v.tr(), "sidebar.resize");
    divider::<S>(p, v, Pane::Sidebar, width, max, label).key("sidebar-divider")
}

/// The line between the Inbox's list and the open Direct Message, in a pane `main_width` wide.
pub(crate) fn dm_list_divider<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    main_width: f32,
) -> El {
    let width = v.dm_list_width_in(main_width);
    let max = dm_list_max(main_width);
    let label = t!(v.tr(), "dm_inbox.resize");
    divider::<S>(p, v, Pane::DmList, width, max, label).key("divider")
}

/// The line at the end of `pane`, with the handle that resizes it and, during a drag, the guide
/// line where the edge would go. Both are out of the layout, so the line takes one point.
fn divider<S: HasViewState>(
    p: &Palette,
    v: &PiluzViewState,
    pane: Pane,
    width: f32,
    max: f32,
    label: &'static str,
) -> El {
    // Rune mirrors the offset in RTL, where a wider pane reaches farther left.
    let guide = v.pane_drag.filter(|drag| drag.pane == pane).map(|drag| {
        el().key("resize-guide")
            .absolute(drag.width - width, 0.0)
            .w(GUIDE_WIDTH)
            .h_full()
            .fill(p.accent)
            .transition(Transition::none())
            .a11y_hidden()
    });
    let handle = el()
        .key("resize-handle")
        .role("separator")
        .orientation(Orientation::Vertical)
        .label(label)
        .range_value(
            f64::from(width),
            f64::from(PANE_MIN_WIDTH),
            f64::from(clamp(max, max)),
        )
        .pin(
            Some(-HANDLE_REACH),
            Some(0.0),
            Some(-HANDLE_REACH),
            Some(0.0),
        )
        .cursor(Cursor::ResizeColumn)
        // Too narrow a target for a Tab stop.
        .focusable(false)
        .on_drag(move |s: &mut S, d: &mut Drag, tx| {
            let v = s.view_state_mut();
            if d.phase == Phase::Down {
                d.data = width;
            }
            // The pointer's travel is not mirrored.
            let outward = if d.direction() == Direction::Rtl {
                -1.0
            } else {
                1.0
            };
            // From the width on screen, so a press that does not move changes nothing.
            let next = clamp(d.data + outward * d.dx, max);
            if d.phase != Phase::Up {
                let drag = Some(PaneDrag { pane, width: next });
                if v.pane_drag == drag {
                    tx.live_only();
                }
                v.pane_drag = drag;
                return;
            }
            v.pane_drag = None;
            tx.instant();
            if d.cancelled() || d.escaped() {
                return;
            }
            if d.clicks >= 2 && d.dx.abs() <= CLICK_TRAVEL {
                v.set_pane_width(pane, None);
            } else if next != d.data {
                v.set_pane_width(pane, Some(next as u16));
            }
        });
    el().w(1.0)
        .h_full()
        .shrink_by(0.0)
        .fill(p.hairline)
        // Over both neighbours, or the one after it would take the pointer from half the handle.
        .paint_order(1)
        .child(handle)
        .children(guide)
}
