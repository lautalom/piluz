//! What the popover menus share: their rows and keyboard movement between them.

use rune::{El, Key, KeyEvent, Tx, row};

use crate::theme::Palette;

/// A row of a popover menu. The caller adds its content and press handler.
pub(crate) fn menu_item(p: &Palette, key: impl Into<String>) -> El {
    row()
        .key(key.into())
        .role("menuitem")
        .focusable(true)
        .w_full()
        .h(32.0)
        .shrink_by(0.0)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(6.0)
        .hover(p.raised)
        // Inside the row: a ring outside it is clipped at the popover's edge.
        .focus_ring(2.0, -2.0, p.accent)
}

/// Which way `ev` moves through a menu: the arrows, or `j` and `k`.
pub(crate) fn menu_step(ev: &KeyEvent) -> Option<isize> {
    match &ev.key {
        Key::Down => Some(1),
        Key::Up => Some(-1),
        Key::Text(t) if t == "j" => Some(1),
        Key::Text(t) if t == "k" => Some(-1),
        _ => None,
    }
}

/// Moves focus `delta` rows from the focused one of `keys`, wrapping at both ends.
pub(crate) fn focus_step(tx: &mut Tx, keys: &[String], delta: isize) {
    let len = keys.len() as isize;
    if len == 0 {
        return;
    }
    let at = keys.iter().position(|key| tx.focus_within(key));
    let next = match at {
        Some(at) => (at as isize + delta).rem_euclid(len),
        None if delta > 0 => 0,
        None => len - 1,
    };
    if let Some(key) = keys.get(next as usize) {
        tx.focus(key.clone(), true);
    }
}
